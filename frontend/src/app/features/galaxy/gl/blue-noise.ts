/**
 * A small tileable blue-noise mask for dithering (progressive void filling, a
 * simplified void-and-cluster): ranks are handed out one at a time to the
 * emptiest spot of a toroidal energy field, so every threshold of the mask is
 * an evenly spread point set. Generated once (deterministic), ~10 ms.
 */

export const BLUE_NOISE_SIZE = 64;
const SIGMA = 1.9;
const RADIUS = 6;

let cached: Uint8Array | null = null;

/** `size`x`size` ranks 0..255 (row-major), tileable in both axes. */
export function blueNoise(size = BLUE_NOISE_SIZE): Uint8Array {
  if (size === BLUE_NOISE_SIZE && cached) {
    return cached;
  }
  const n = size * size;
  const energy = new Float32Array(n);
  const taken = new Uint8Array(n);
  const out = new Uint8Array(n);
  const span = RADIUS * 2 + 1;
  const kernel = new Float32Array(span * span);
  for (let dy = -RADIUS; dy <= RADIUS; dy++) {
    for (let dx = -RADIUS; dx <= RADIUS; dx++) {
      kernel[(dy + RADIUS) * span + dx + RADIUS] = Math.exp(
        -(dx * dx + dy * dy) / (2 * SIGMA * SIGMA),
      );
    }
  }
  // Tiny deterministic jitter breaks the ties of the empty field.
  let s = 0x9e3779b9;
  for (let i = 0; i < n; i++) {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    energy[i] = (s / 4294967296) * 1e-4;
  }
  for (let rank = 0; rank < n; rank++) {
    let best = 0;
    let bestE = Infinity;
    for (let i = 0; i < n; i++) {
      if (taken[i] === 0 && energy[i] < bestE) {
        bestE = energy[i];
        best = i;
      }
    }
    taken[best] = 1;
    out[best] = Math.floor((rank * 256) / n);
    const bx = best % size;
    const by = (best - bx) / size;
    for (let dy = -RADIUS; dy <= RADIUS; dy++) {
      const y = (by + dy + size) % size;
      for (let dx = -RADIUS; dx <= RADIUS; dx++) {
        const x = (bx + dx + size) % size;
        energy[y * size + x] += kernel[(dy + RADIUS) * span + dx + RADIUS];
      }
    }
  }
  if (size === BLUE_NOISE_SIZE) {
    cached = out;
  }
  return out;
}
