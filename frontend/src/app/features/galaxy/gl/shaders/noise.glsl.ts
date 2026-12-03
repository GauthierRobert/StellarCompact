/**
 * GLSL ES 3.00 noise library shared by the galaxy bake, deep-field and system
 * shaders. Integer hashes only (no `sin(dot())`), so every GPU produces the
 * same field; lattice noise is periodic in {@link NOISE_PERIOD} cells so the
 * CPU can wrap octave origins in float64 and float32 never sees a large
 * coordinate.
 */

/** Lattice period (cells) of `gnoise` / `cellBlob`; a power of two. */
export const NOISE_PERIOD = 1024;

export const NOISE_GLSL = `
uint hash2(uvec2 p, uint s) {
  uint h = (p.x * 0x9E3779B1u) ^ (p.y * 0x85EBCA77u) ^ (s * 0xC2B2AE3Du);
  h ^= h >> 15; h *= 0x2C1B3C6Du; h ^= h >> 12; h *= 0x297A2D39u; h ^= h >> 15;
  return h;
}
float h01(uint h) { return float(h >> 8) * (1.0 / 16777216.0); }
vec2 h2(uint h) {
  return vec2(float(h & 0xFFFFu), float(h >> 16)) * (1.0 / 65535.0);
}
// Gradient noise in ~[-1,1], periodic in ${NOISE_PERIOD} cells. q must be >= 0.
float gnoise(vec2 q, uint s) {
  vec2 i = floor(q);
  vec2 f = q - i;
  uvec2 c0 = uvec2(ivec2(i)) & ${NOISE_PERIOD - 1}u;
  uvec2 c1 = (c0 + 1u) & ${NOISE_PERIOD - 1}u;
  vec2 u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  float a = dot(h2(hash2(c0, s)) * 2.0 - 1.0, f);
  float b = dot(h2(hash2(uvec2(c1.x, c0.y), s)) * 2.0 - 1.0, f - vec2(1.0, 0.0));
  float c = dot(h2(hash2(uvec2(c0.x, c1.y), s)) * 2.0 - 1.0, f - vec2(0.0, 1.0));
  float d = dot(h2(hash2(c1, s)) * 2.0 - 1.0, f - vec2(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 1.6;
}
// One soft blob per lattice cell (present with probability 'prob'), jittered
// but kept inside its cell so a single cell lookup suffices. Returns the blob
// profile in x (0..1), a per-blob random in y, and the squared distance in
// blob radii in z.
vec3 cellBlob(vec2 q, uint s, float prob) {
  vec2 i = floor(q);
  vec2 f = q - i;
  uint h = hash2(uvec2(ivec2(i)) & ${NOISE_PERIOD - 1}u, s);
  float pick = h01(h);
  if (pick >= prob) { return vec3(0.0, 0.0, 9.0); }
  vec2 j = h2(hash2(uvec2(ivec2(i)) & ${NOISE_PERIOD - 1}u, s + 7u));
  float rnd = h01(h * 0x9E3779B1u);
  float rad = 0.07 + 0.10 * rnd;
  vec2 c = vec2(0.30) + j * 0.40;
  vec2 dv = (f - c) / rad;
  float d2 = dot(dv, dv);
  // Compact support (zero at 1.73 radii <= 0.3 cells): no seam at cell edges.
  float t = max(0.0, 1.0 - d2 / 3.0);
  return vec3(t * t * t, pick / prob, d2);
}
`;
