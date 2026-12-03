/**
 * Star photometry for the renderer: black-body colour per spectral class,
 * brightness -> linear flux, and the point-spread-function sizing rules. Pure
 * maths, mirrored by the star shader (`shaders/stars.glsl.ts`) — keep in sync.
 *
 * Model (astrophotograph, not "sprites"): every star has the SAME PSF — a tight
 * Gaussian core plus a faint `theta^-3` wing — scaled by its flux. A brighter
 * star looks bigger only because more of the wing rises above the noise floor,
 * so the visible radius grows with the CUBE ROOT of flux.
 */

/** Effective temperatures (K) of classes O,B,A,F,G,K,M (render-model order). */
export const CLASS_TEMPERATURE_K: readonly number[] = [35000, 16000, 8800, 6800, 5700, 4500, 3300];

/** Chroma boost applied to the (pale) physical black-body colours. */
export const STAR_CHROMA_BOOST = 1.75;

function srgbToLinear(c: number): number {
  return c <= 0.04045 ? c / 12.92 : Math.pow((c + 0.055) / 1.055, 2.4);
}

/**
 * Linear-light RGB of a black body at `kelvin` (1000..40000 K), normalised so
 * the largest channel is 1. Uses the Helland fit (sRGB-encoded) and converts
 * to linear — doing star colour in gamma space roughly doubles saturation.
 */
export function blackbodyLinear(kelvin: number): [number, number, number] {
  const t = Math.min(40000, Math.max(1000, kelvin)) / 100;
  let r: number;
  let g: number;
  let b: number;
  if (t <= 66) {
    r = 255;
    g = 99.4708025861 * Math.log(t) - 161.1195681661;
    b = t <= 19 ? 0 : 138.5177312231 * Math.log(t - 10) - 305.0447927307;
  } else {
    r = 329.698727446 * Math.pow(t - 60, -0.1332047592);
    g = 288.1221695283 * Math.pow(t - 60, -0.0755148492);
    b = 255;
  }
  const lin = [r, g, b].map((v) => srgbToLinear(Math.min(255, Math.max(0, v)) / 255));
  const m = Math.max(lin[0], lin[1], lin[2], 1e-6);
  return [lin[0] / m, lin[1] / m, lin[2] / m];
}

/** Push a linear colour away from its own luminance by `boost`, renormalised. */
export function boostChroma(
  c: readonly [number, number, number],
  boost: number,
): [number, number, number] {
  const l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
  const o = c.map((v) => Math.max(0.02, l + (v - l) * boost));
  const m = Math.max(o[0], o[1], o[2]);
  return [o[0] / m, o[1] / m, o[2] / m];
}

/** Linear RGB tint per spectral class index (0 = O .. 6 = M). */
export const CLASS_TINT_LINEAR: readonly (readonly [number, number, number])[] =
  CLASS_TEMPERATURE_K.map((k) => boostChroma(blackbodyLinear(k), STAR_CHROMA_BOOST));

/** Tint of a spectral class index; unknown indices read as G. */
export function classTint(k: number): readonly [number, number, number] {
  return CLASS_TINT_LINEAR[k] ?? CLASS_TINT_LINEAR[4];
}

/**
 * Exponent compressing true luminosity into display flux. Real stars span
 * 600:1 here; 0.62 keeps ~55:1, enough for faint dwarfs to stay visible while
 * the rare O/B stars dominate (the photographic brightness hierarchy).
 */
export const FLUX_GAMMA = 0.62;

/**
 * Linear flux of a star from its perceptual brightness `b` in [0,1]
 * (`normalizeBrightness`: b = log10(L + 1) / log10(31)) and giant flag.
 * A Sun-like star (L = 1) has flux 1.
 */
export function starFlux(b: number, giant = 0): number {
  const bb = b < 0 ? 0 : b > 1 ? 1 : b;
  const lum = Math.pow(31, bb) - 1;
  return Math.pow(Math.max(lum, 0.02), FLUX_GAMMA) * (giant > 0.5 ? 1.5 : 1);
}

/** Smallest core sigma (target px) that samples stably under sub-pixel motion. */
export const SIGMA_MIN_PX = 0.65;
/** Design core sigma in CSS px (multiplied by the pixel scale). */
export const SIGMA_CSS_PX = 0.62;

/**
 * Core sigma in target pixels and the energy-conserving intensity factor.
 * `pxScale` = devicePixelRatio x internal resolution scale. A sigma below
 * {@link SIGMA_MIN_PX} would flicker as the star crosses pixel centres, so it
 * is clamped and the peak scaled by `(true / clamped)^2`: the star spreads and
 * dims, its summed light is unchanged.
 */
export function psfSigma(pxScale: number): { sigma: number; energy: number } {
  const trueSigma = SIGMA_CSS_PX * Math.max(pxScale, 1e-3);
  const sigma = Math.max(trueSigma, SIGMA_MIN_PX);
  const ratio = trueSigma / sigma;
  return { sigma, energy: ratio * ratio };
}

/** Wing amplitude relative to the core peak. */
export const WING_K = 0.045;
/** Wing scale radius, CSS px. */
export const WING_R0_CSS_PX = 1.6;
/** Intensity floor below which the PSF is cropped (keeps quads small). */
export const PSF_FLOOR = 0.006;
/** Largest quad half-size, CSS px (overdraw cap). */
export const PSF_MAX_RADIUS_CSS_PX = 72;

/**
 * Quad half-size (target px) for a star of display flux `f` — where the
 * `theta^-3` wing falls below {@link PSF_FLOOR}: cube-root growth with flux.
 */
export function psfRadius(f: number, pxScale: number): number {
  const { sigma } = psfSigma(pxScale);
  const core = 3 * sigma;
  const wing = WING_R0_CSS_PX * pxScale * Math.cbrt(Math.max(f, 0) * (WING_K / PSF_FLOOR));
  return Math.min(Math.max(core, wing), PSF_MAX_RADIUS_CSS_PX * pxScale);
}

/** Display flux at which diffraction spikes start / are at full strength. */
export const SPIKE_FLUX_MIN = 2.2;
export const SPIKE_FLUX_FULL = 7;
/** One shared spike orientation (the "instrument roll"), radians. */
export const SPIKE_ROLL = 0.33;

/** Spike strength 0..1 of a star of display flux `f` (smoothstep gate). */
export function spikeStrength(f: number): number {
  const t = Math.min(1, Math.max(0, (f - SPIKE_FLUX_MIN) / (SPIKE_FLUX_FULL - SPIKE_FLUX_MIN)));
  return t * t * (3 - 2 * t);
}

/**
 * Exposure gain on star flux as a function of physical zoom level (0 = a small
 * galaxy fills the screen). Zoomed out, thousands of stars share the frame and
 * each is a faint grain; zoomed in, the few left are exposed up — the way a
 * camera is exposed for its field.
 */
export function starGain(physicalLevel: number): number {
  const l = Math.min(11, Math.max(-12, physicalLevel));
  return 0.5 * Math.pow(2, 0.2 * l);
}

/** Twinkle amplitude: gentle when zoomed out, gone once stars are a destination. */
export function twinkleAmount(physicalLevel: number): number {
  const t = Math.min(1, Math.max(0, (5 - physicalLevel) / 3));
  return 0.07 * t;
}
