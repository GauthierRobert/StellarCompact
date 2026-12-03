/**
 * Overlay shaders (phase-1 carry-over, unchanged GLSL): ownership / battle /
 * blockade marks, empire influence fields, trade lanes, the fog-of-war veil,
 * interstellar objects and the named sector grid. All work in device px and are
 * composited AFTER tone mapping, so their colours reach the screen exactly.
 */

// Fog reveal-disk uniform-array cap. If more than this many reveal disks are in
// view, the CPU keeps the N nearest the screen centre (bounded shader work).
export const FOG_MAX_REVEALS = 64;

// Ownership tint / fleet+battle / blockade marks, composited ON TOP of the star
// field in a dedicated instanced pass. Each mark is a quad centred on the joined
// star's screen position; the fragment shader draws a soft ownership glow plus a
// battle pulse and/or a blockade ring. Additive (premultiplied) so it reads as a
// luminous accent on the black void without occluding the underlying star.
export const OVERLAY_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;     // unit quad [-1,1]
layout(location = 1) in vec2 aCenter;     // screen px (joined star position)
layout(location = 2) in float aRadius;    // marker radius px
layout(location = 3) in vec3 aColor;      // ownership tint rgb 0..1
layout(location = 4) in float aFlags;     // bit0 battle, bit1 blockade, bit2 hasTint
layout(location = 5) in float aActivity;  // 0..2 activity level
uniform vec2 uViewportPx;
out vec2 vLocal;
out vec3 vColor;
out float vFlags;
out float vActivity;
void main() {
  vec2 px = aCenter + aCorner * aRadius;
  vec2 clip = (px / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vLocal = aCorner;
  vColor = aColor;
  vFlags = aFlags;
  vActivity = aActivity;
}
`;

export const OVERLAY_FRAG = `#version 300 es
precision highp float;
in vec2 vLocal;
in vec3 vColor;
in float vFlags;
in float vActivity;
out vec4 outColor;
uniform float uTime;
void main() {
  float d = length(vLocal);              // 0 centre .. 1 quad edge
  if (d > 1.0) { discard; }
  bool battle = mod(floor(vFlags + 0.5), 2.0) >= 1.0;
  bool blockade = mod(floor(vFlags * 0.5 + 0.5), 2.0) >= 1.0;
  bool hasTint = mod(floor(vFlags * 0.25 + 0.5), 2.0) >= 1.0;

  vec3 acc = vec3(0.0);

  // Ownership tint: a soft halo ring around the star (does not wash the core),
  // intensity gently scaled by activity so busy systems read brighter.
  if (hasTint) {
    float ring = smoothstep(0.55, 0.30, d) - smoothstep(0.30, 0.0, d);
    float glow = (1.0 - d) * (1.0 - d) * 0.35;
    float amp = 0.45 + 0.18 * clamp(vActivity, 0.0, 2.0);
    acc += vColor * (ring * 0.9 + glow) * amp;
  }

  // Battle: red pulsing core PLUS an expanding shock ring so a contested system
  // visibly throbs and draws the eye (gamified "something is happening here").
  if (battle) {
    float pulse = 0.55 + 0.45 * sin(uTime * 6.0);
    float core = smoothstep(0.4, 0.0, d);
    acc += vec3(1.0, 0.25, 0.18) * core * pulse * 1.0;
    // Outward ping: a ring sweeps from the core to the edge on a ~1.4s cycle.
    float ping = fract(uTime * 0.7);
    float ringR = ping * 0.85;
    float ring = exp(-pow((d - ringR) * 9.0, 2.0)) * (1.0 - ping);
    acc += vec3(1.0, 0.30, 0.22) * ring * 0.9;
  }

  // Blockade: a pulsing amber ring near the quad edge (dashed-feel via angle).
  if (blockade) {
    float pulse = 0.65 + 0.35 * sin(uTime * 3.5);
    float ring = smoothstep(0.05, 0.0, abs(d - 0.78));
    // Angular gating gives a segmented "cordon" read rather than a solid ring.
    float ang = atan(vLocal.y, vLocal.x);
    float seg = 0.55 + 0.45 * sin(ang * 8.0 - uTime * 1.5);
    acc += vec3(1.0, 0.72, 0.25) * ring * pulse * (0.4 + 0.6 * seg);
  }

  float a = clamp(max(max(acc.r, acc.g), acc.b), 0.0, 1.0);
  // Premultiplied additive output (blend func ONE, ONE).
  outColor = vec4(acc, a);
}
`;

// --- Empire territory influence fields (E-immersive) ----------------------

// One soft additive gaussian per controlled system. Overlapping nodes of one
// faction sum into a coherent coloured region (a "border glow") that sits UNDER
// the star field. Drawn into the sceneFbo after the nebula so it blooms subtly.
export const TERRITORY_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;     // unit quad [-1,1]
layout(location = 1) in vec2 aCenter;     // screen px
layout(location = 2) in float aRadius;    // screen px
layout(location = 3) in vec3 aTint;       // ownership rgb 0..1
uniform vec2 uViewportPx;
out vec2 vLocal;
out vec3 vTint;
void main() {
  vec2 px = aCenter + aCorner * aRadius;
  vec2 clip = (px / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vLocal = aCorner;
  vTint = aTint;
}
`;

export const TERRITORY_FRAG = `#version 300 es
precision highp float;
in vec2 vLocal;
in vec3 vTint;
out vec4 outColor;
void main() {
  float d = length(vLocal);          // 0 centre .. 1 quad edge
  if (d > 1.0) { discard; }
  // Broad, soft gaussian-ish falloff; gentle so overlapping nodes accumulate
  // into a faint regional aura that tints the galaxy without shattering it into
  // bright discs or washing out the stars drawn on top.
  float fill = pow(max(0.0, 1.0 - d), 2.0);
  // A faint mid-radius rim so a faction reads as territory with a soft *edge*
  // (a border falloff), not just a centre-weighted blob. The rim peaks where a
  // single node's field is mid-strength; where many nodes overlap the interior
  // the fills dominate, so the rim only shows at a region's outer boundary.
  float rim = exp(-pow((d - 0.62) * 4.2, 2.0));
  float a = fill * 0.085 + rim * 0.05;
  // Premultiplied additive output (blend func ONE, ONE).
  outColor = vec4(vTint * a, a);
}
`;

// --- Trade-route lanes (E-immersive) ---------------------------------------

// One oriented rectangle per route, stretched between its two screen-px
// endpoints. A bright travelling pulse runs along the lane so routes feel
// alive; contested lanes flicker. Additive on top of the star field.
export const ROUTE_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;     // unit quad [-1,1]: x along lane 0..1 (remapped), y across
layout(location = 1) in vec2 aA;          // screen px endpoint A
layout(location = 2) in vec2 aB;          // screen px endpoint B
layout(location = 3) in float aHalfW;     // half lane width px
layout(location = 4) in vec3 aColor;      // lane rgb 0..1
uniform vec2 uViewportPx;
out vec2 vLane;     // x: 0..1 along lane, y: -1..1 across
out vec3 vColor;
void main() {
  // Remap corner.x from [-1,1] to t in [0,1] along the lane.
  float t = aCorner.x * 0.5 + 0.5;
  vec2 dir = aB - aA;
  float len = max(length(dir), 1e-3);
  vec2 ndir = dir / len;
  vec2 perp = vec2(-ndir.y, ndir.x);
  vec2 px = mix(aA, aB, t) + perp * aCorner.y * aHalfW;
  vec2 clip = (px / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vLane = vec2(t, aCorner.y);
  vColor = aColor;
}
`;

export const ROUTE_FRAG = `#version 300 es
precision highp float;
in vec2 vLane;
in vec3 vColor;
out vec4 outColor;
uniform float uTime;
uniform float uLaneAlpha;   // zoom-gated base lane alpha
void main() {
  // Across-lane falloff: bright at centre line, fades to the edges.
  float across = 1.0 - abs(vLane.y);
  float lane = smoothstep(0.0, 1.0, across);
  float base = lane * uLaneAlpha;

  // Travelling pulse: a moving bright comet along the lane.
  float head = fract(uTime * 0.25);
  float dist = abs(vLane.x - head);
  dist = min(dist, 1.0 - dist);          // wrap-around distance
  float pulse = exp(-dist * dist * 90.0) * lane;

  float a = clamp(base + pulse * 0.9, 0.0, 1.0);
  vec3 rgb = vColor * (base + pulse);
  // Premultiplied additive output (blend func ONE, ONE).
  outColor = vec4(rgb, a);
}
`;

// --- Fog-of-war veil (E-immersive) -----------------------------------------

// A fullscreen veil over unexplored space. The union of reveal disks (passed as
// screen-px uniforms) is punched clear; the veil ramps in over a soft falloff
// band so faint scenery still shimmers through unexplored space (not opaque).
// Standard alpha blend (SRC_ALPHA, ONE_MINUS_SRC_ALPHA).
export const FOG_FRAG = `#version 300 es
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform vec2 uViewportPx;
uniform int uRevealCount;
uniform vec3 uReveals[${FOG_MAX_REVEALS}];   // xy = screen px centre, z = radius px
uniform float uVeilStrength;                 // 0 at galaxy scale -> 1 at region/system
void main() {
  vec2 fragPx = vec2(vUv.x, 1.0 - vUv.y) * uViewportPx;
  // Find how "revealed" this pixel is: 1 well inside any disk, 0 far outside.
  float reveal = 0.0;
  for (int i = 0; i < ${FOG_MAX_REVEALS}; i++) {
    if (i >= uRevealCount) { break; }
    vec3 rv = uReveals[i];
    float r = max(rv.z, 1.0);
    float d = distance(fragPx, rv.xy);
    // Soft edge: clear within (r - band), ramp to veiled by r.
    float band = r * 0.35;
    float inside = 1.0 - smoothstep(r - band, r, d);
    reveal = max(reveal, inside);
  }
  // The galaxy's luminous structure is distant scenery, not secret intel — the
  // veil fades out at galaxy scale (uVeilStrength->0) so the whole disc is
  // visible when zoomed out, and only hides unexplored DETAIL once you zoom into
  // a region/system. (Fog-correctness is enforced by the overlay store, which is
  // already server-side fog-filtered; the veil is purely a visual dimming.)
  float MAX_VEIL = 0.82;
  float a = (1.0 - reveal) * MAX_VEIL * uVeilStrength;
  vec3 veil = vec3(0.0, 0.01, 0.03);
  outColor = vec4(veil, a);
}
`;

// --- Interstellar objects (deep-space landmarks) ---------------------------

// One quad per object; the fragment shader procedurally draws each kind's look
// in local quad space [-1,1]. Drawn into the sceneFbo (so it blooms + tone-maps
// with everything else) with standard alpha blending so the blackhole/wormhole
// can punch a dark core while bright rings/cores still exceed the bloom knee.
export const OBJECT_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;     // unit quad [-1,1]
layout(location = 1) in vec2 aCenter;     // screen px
layout(location = 2) in float aRadius;    // drawn radius px (quad half-size)
layout(location = 3) in float aKind;      // OBJECT_KIND_CODE
layout(location = 4) in float aPhase;     // stable phase + accumulated time
layout(location = 5) in float aSelected;  // 1 = draw focus ring
layout(location = 6) in float aFade;      // LOD cross-fade 0..1
layout(location = 7) in vec3 aTint;       // primary rgb 0..1
layout(location = 8) in vec3 aTint2;      // secondary rgb 0..1
uniform vec2 uViewportPx;
out vec2 vLocal;       // [-1,1] across the object quad
out float vKind;
out float vPhase;
out float vSelected;
out float vFade;
out vec3 vTint;
out vec3 vTint2;
void main() {
  // Quad is oversized vs the object radius so beams/spikes/focus ring fit.
  vec2 px = aCenter + aCorner * aRadius * 1.6;
  vec2 clip = (px / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vLocal = aCorner * 1.6;   // so |vLocal|==1 sits at the object radius
  vKind = aKind;
  vPhase = aPhase;
  vSelected = aSelected;
  vFade = aFade;
  vTint = aTint;
  vTint2 = aTint2;
}
`;

export const OBJECT_FRAG = `#version 300 es
precision highp float;
in vec2 vLocal;
in float vKind;
in float vPhase;
in float vSelected;
in float vFade;
in vec3 vTint;
in vec3 vTint2;
out vec4 outColor;

const float PI = 3.14159265;

float hash11(float p) {
  p = fract(p * 0.1031);
  p *= p + 33.33;
  p *= p + p;
  return fract(p);
}
float hash21(vec2 p) {
  vec3 p3 = fract(vec3(p.xyx) * 0.1031);
  p3 += dot(p3, p3.yzx + 33.33);
  return fract((p3.x + p3.y) * p3.z);
}
float vnoise(vec2 p) {
  vec2 i = floor(p); vec2 f = fract(p);
  vec2 u = f * f * (3.0 - 2.0 * f);
  float a = hash21(i), b = hash21(i + vec2(1.0, 0.0));
  float c = hash21(i + vec2(0.0, 1.0)), d = hash21(i + vec2(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}
float fbm(vec2 p) {
  float v = 0.0, a = 0.5;
  for (int i = 0; i < 4; i++) { v += a * vnoise(p); p = p * 2.03 + 7.1; a *= 0.5; }
  return v;
}

void main() {
  vec2 q = vLocal;            // -1.6..1.6; object edge at |q|==1
  float r = length(q);
  float ph = vPhase;
  int kind = int(vKind + 0.5);
  vec3 col = vec3(0.0);
  float alpha = 0.0;

  if (kind == 0) {
    // NEBULA: layered fbm clouds, two tints, embedded young stars. Additive feel
    // via high colour + moderate alpha. Soft, billowing, irregular.
    float cl = 0.0;
    for (int i = 0; i < 3; i++) {
      vec2 off = vec2(cos(ph + float(i) * 2.1), sin(ph * 1.3 + float(i)));
      float n = fbm(q * (1.6 + float(i) * 0.7) + off + vec2(ph * 0.05, 0.0));
      cl += n * (0.6 - float(i) * 0.12);
    }
    float fall = smoothstep(1.0, 0.05, r);
    cl = pow(clamp(cl * fall, 0.0, 1.0), 1.4);
    float mixc = fbm(q * 2.2 + 3.0);
    col = mix(vTint, vTint2, mixc) * cl * 1.6;
    // Embedded young stars: a few sharp bright points.
    float stars = 0.0;
    for (int i = 0; i < 5; i++) {
      vec2 sp = (vec2(hash11(ph + float(i) * 7.0), hash11(ph + float(i) * 13.0)) - 0.5) * 1.3;
      float d = length(q - sp);
      stars += exp(-d * d * 600.0) * (0.6 + 0.4 * sin(ph * 3.0 + float(i)));
    }
    col += vec3(1.0) * stars;
    alpha = clamp(cl * 0.8 + stars, 0.0, 1.0);
  } else if (kind == 1) {
    // BLACKHOLE: dark core, bright accretion disk ring, sharp photon ring.
    float core = 0.34;
    float disk = smoothstep(0.0, 0.32, r) * smoothstep(1.0, 0.34, r);
    float doppler = 0.6 + 0.4 * cos(atan(q.y, q.x) - ph);
    col = mix(vTint, vTint2, smoothstep(core, 1.0, r)) * disk * 1.7 * doppler;
    float photon = exp(-pow((r - core * 1.12) * 26.0, 2.0));
    col += mix(vTint2, vec3(1.0), 0.4) * photon * 1.4;
    float diskA = clamp(disk * doppler + photon, 0.0, 1.0);
    // Dark core punched on top (low rgb, high alpha) — alpha blending darkens.
    float dark = smoothstep(core, core * 0.7, r);
    col = mix(col, vec3(0.0, 0.004, 0.012), dark);
    alpha = max(diskA, dark);
  } else if (kind == 2) {
    // PULSAR: brilliant core + twin sweeping beams + faint synchrotron halo.
    float ang = ph;
    float pulse = 0.45 + 0.55 * abs(sin(ph * 2.7));
    vec2 dir = vec2(cos(ang), sin(ang));
    float along = dot(q, dir);
    float across = abs(dot(q, vec2(-dir.y, dir.x)));
    float beam = exp(-across * across * 60.0) * smoothstep(1.6, 0.0, abs(along)) * pulse;
    float halo = exp(-r * r * 4.0) * 0.5;
    float core = exp(-r * r * 220.0);
    col = mix(vTint, vec3(1.0), core) * (beam + halo + core * 2.0);
    alpha = clamp(beam + halo + core, 0.0, 1.0);
  } else if (kind == 3) {
    // WORMHOLE: luminous ring + swirling interior + dark centre aperture.
    float ang = atan(q.y, q.x);
    float swirl = 0.5 + 0.5 * sin(ang * 4.0 + r * 14.0 - ph * 2.0);
    float interior = smoothstep(0.82, 0.1, r) * swirl;
    col = mix(vTint, vTint2, swirl) * interior * 1.3;
    float ring = exp(-pow((r - 0.82) * 12.0, 2.0));
    col += vTint2 * ring * 1.6;
    float dark = smoothstep(0.45, 0.1, r);
    col = mix(col, vec3(0.004, 0.006, 0.02), dark * 0.92);
    alpha = clamp(interior + ring + dark * 0.92, 0.0, 1.0);
  } else if (kind == 4) {
    // ASTEROID FIELD: scattered dim rocky dots in a loose annulus. No glow.
    float rock = 0.0;
    vec3 rc = vTint;
    for (int i = 0; i < 80; i++) {
      float fi = float(i);
      float a = hash11(ph + fi * 1.7) * 6.2831853;
      float rr = 0.35 + 0.6 * sqrt(hash11(ph + fi * 2.3 + 5.0));
      vec2 sp = vec2(cos(a), sin(a)) * rr;
      float d = length(q - sp);
      float dot_ = exp(-d * d * 2400.0);
      rock += dot_;
      rc = mix(rc, ((int(i) & 1) == 0) ? vTint : vTint2, dot_);
    }
    col = rc * clamp(rock, 0.0, 1.0);
    alpha = clamp(rock, 0.0, 1.0) * 0.9;
  } else if (kind == 5) {
    // ROGUE PLANET: small dim lit sphere, no star glow.
    float pr = 0.7;
    if (r > pr) { discard; }
    float z = sqrt(max(0.0, pr * pr - dot(q, q)));
    vec3 n = normalize(vec3(q, z));
    vec3 lightDir = normalize(vec3(cos(ph * 0.1), sin(ph * 0.1), 0.5));
    float lit = 0.1 + 0.9 * smoothstep(0.0, 0.4, dot(n, lightDir));
    col = vTint * lit;
    alpha = 1.0;
  } else {
    // SUPERNOVA REMNANT: bright irregular shock shell + wispy interior.
    float ang = atan(q.y, q.x);
    float fil = fbm(vec2(ang * 3.0, r * 5.0) + ph * 0.2);
    float shell = exp(-pow((r - (0.78 + 0.12 * fil)) * 9.0, 2.0));
    float shimmer = 0.8 + 0.2 * sin(ph + ang * 6.0);
    float interior = smoothstep(0.92, 0.1, r) * fbm(q * 3.0 + ph) * 0.4;
    col = vTint * shell * 1.6 * shimmer + vTint2 * interior * 1.4;
    alpha = clamp(shell * shimmer + interior, 0.0, 1.0);
  }

  // Selection focus ring just outside the object radius.
  if (vSelected > 0.5) {
    float ring = exp(-pow((r - 1.25) * 22.0, 2.0));
    col += vec3(0.6, 0.78, 1.0) * ring * 1.2;
    alpha = max(alpha, ring);
  }

  alpha *= vFade;
  if (alpha <= 0.003) { discard; }
  outColor = vec4(col * vFade, alpha);
}
`;

// --- Named sector grid (navigational overlay) ------------------------------

// One quad per in-view cell, drawn to the DEFAULT framebuffer AFTER the fog veil
// (so the grid stays readable everywhere). Thin boundary + subtle tinted fill;
// hover/selection escalate the look; selected cells get corner ticks. Standard
// alpha blending. Empty/disabled -> the pass is skipped entirely.
export const SECTOR_VERT = `#version 300 es
precision highp float;
layout(location = 0) in vec2 aCorner;     // unit quad [-1,1]
layout(location = 1) in vec2 aCenter;     // screen px centre
layout(location = 2) in float aHalf;      // half-extent px
layout(location = 3) in vec3 aTint;       // owner rgb 0..1 (or neutral)
layout(location = 4) in float aHasTint;   // 1 = tinted owner
layout(location = 5) in float aLineAlpha;
layout(location = 6) in float aFillAlpha;
layout(location = 7) in float aSelected;
layout(location = 8) in float aHovered;
uniform vec2 uViewportPx;
out vec2 vLocal;       // [-1,1] across the cell
out float vHalfPx;     // half-extent in px (for px-accurate borders)
out vec3 vTint;
out float vLineAlpha;
out float vFillAlpha;
out float vSelected;
out float vHovered;
void main() {
  vec2 px = aCenter + aCorner * aHalf;
  vec2 clip = (px / uViewportPx) * 2.0 - 1.0;
  clip.y = -clip.y;
  gl_Position = vec4(clip, 0.0, 1.0);
  vLocal = aCorner;
  vHalfPx = aHalf;
  vTint = aTint;
  vLineAlpha = aLineAlpha;
  vFillAlpha = aFillAlpha;
  vSelected = aSelected;
  vHovered = aHovered;
}
`;

export const SECTOR_FRAG = `#version 300 es
precision highp float;
in vec2 vLocal;
in float vHalfPx;
in vec3 vTint;
in float vLineAlpha;
in float vFillAlpha;
in float vSelected;
in float vHovered;
out vec4 outColor;
void main() {
  // Distance (in px) to the nearest cell edge.
  vec2 edgePx = (1.0 - abs(vLocal)) * vHalfPx;
  float edge = min(edgePx.x, edgePx.y);
  float lineW = vSelected > 0.5 ? 2.0 : 1.0;
  float line = 1.0 - smoothstep(lineW, lineW + 1.0, edge);

  // Subtle fill across the whole cell.
  float a = vFillAlpha;
  vec3 col = vTint * vFillAlpha;

  // Boundary line.
  col = mix(col, vTint, line * vLineAlpha);
  a = max(a, line * vLineAlpha);

  // Selected: corner ticks (short bright marks near each corner).
  if (vSelected > 0.5) {
    float tickLen = min(vHalfPx * 0.36, 18.0);
    bool nearCornerX = edgePx.x < tickLen;
    bool nearCornerY = edgePx.y < tickLen;
    float onX = (1.0 - smoothstep(2.0, 3.0, edgePx.y)) * (nearCornerX ? 1.0 : 0.0);
    float onY = (1.0 - smoothstep(2.0, 3.0, edgePx.x)) * (nearCornerY ? 1.0 : 0.0);
    float tick = max(onX, onY);
    col = mix(col, vTint, tick);
    a = max(a, tick * 0.9);
  }

  if (a <= 0.003) { discard; }
  outColor = vec4(col, a);
}
`;
