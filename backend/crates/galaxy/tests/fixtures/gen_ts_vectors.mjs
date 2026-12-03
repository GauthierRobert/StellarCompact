#!/usr/bin/env node
// Regenerates ts_catalog_vectors.json: golden vectors produced by the REAL
// TypeScript client generator (frontend/src/app/features/galaxy/catalog-generator.ts),
// which tests/ts_parity.rs asserts the Rust crate reproduces bit-for-bit.
//
//   node backend/crates/galaxy/tests/fixtures/gen_ts_vectors.mjs
//
// Needs only Node >= 22.13 (no npm install, no frontend node_modules): the
// TypeScript source is type-stripped in memory with node:module and imported
// from a temp file; nothing is written into frontend/.
//
// Conventions: 64-bit integers are decimal strings; every double is the
// 16-hex-digit big-endian IEEE-754 bit pattern, so no decimal parsing can blur
// a last-bit difference.

import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import * as nodeModule from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '../../../../..');
const tsRelPath = 'frontend/src/app/features/galaxy/catalog-generator.ts';
const tsSource = readFileSync(join(repo, tsRelPath), 'utf8');

if (typeof nodeModule.stripTypeScriptTypes !== 'function') {
  throw new Error(`Node ${process.version} lacks module.stripTypeScriptTypes; use Node >= 22.13`);
}
process.removeAllListeners('warning'); // silence the ExperimentalWarning banner
const tmp = mkdtempSync(join(tmpdir(), 'stellar-ts-vectors-'));
let gen;
try {
  const jsPath = join(tmp, 'catalog-generator.mjs');
  writeFileSync(jsPath, nodeModule.stripTypeScriptTypes(tsSource));
  gen = await import(pathToFileURL(jsPath).href);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}

// --- encoding helpers -------------------------------------------------------

const f64 = new Float64Array(1);
const u64 = new BigUint64Array(f64.buffer);
const bitsOf = (v) => {
  f64[0] = v;
  return u64[0];
};
const hex = (v) => bitsOf(v).toString(16).padStart(16, '0');
const signed = (v) => BigInt.asIntN(64, v).toString();
const wrap = (v) => BigInt.asIntN(64, v);

// --- sample sets ------------------------------------------------------------

/** Seeds as signed 64-bit values (how they travel on the wire). */
const SEEDS = [
  0xc0ffeen,
  0n,
  1n,
  -1n,
  0x1234n,
  0xabcdef01n,
  BigInt.asIntN(64, 0xdeadbeefcafebaben),
  -(2n ** 63n),
  2n ** 63n - 1n,
];

const CELLS = [
  [0, 0], [3, -2], [-7, 5], [9, 9], [-4, -11], [-1, -1], [1, 0], [0, -1],
  [19, 0], [-20, -20], [14, -14], [0, -20], [12, 15], [25, 3], [-3, 2],
];

// --- hashing primitives -----------------------------------------------------

const mix = [0n, 1n, -1n, 42n, -(2n ** 63n), 2n ** 63n - 1n, 0x9e3779b97f4a7c15n].map((z) => [
  signed(z),
  signed(gen.mix(BigInt.asUintN(64, z))),
]);

const combine = [
  [],
  [0n],
  [1n, 2n, 3n],
  [3n, 2n, 1n],
  [-1n, -2n],
  [0xc0ffeen, 3n, -2n],
  [-(2n ** 63n), 2n ** 63n - 1n, 0n, 7n],
].map((input) => {
  const hash = gen.combine(...input);
  return { in: input.map(signed), hash: signed(hash), unit: hex(gen.toUnitDouble(hash)) };
});

const salts = Object.entries(gen.Salt).map(([name, ordinal]) => [
  name,
  ordinal,
  hex(gen.unit(0xc0ffeen, ordinal)),
]);

// --- density field ----------------------------------------------------------

const densityPoints = [
  [0, 0], [1e-7, 0], [0, -1e-7], [5e-7, 5e-7], [0.5, -0.25], [1, 0], [0, 1], [-1, 0], [0.9999, 0],
  [1000, 0], [0, -1000], [-600, 800], [600, 800.0000001], [707.1067811865476, 707.1067811865476],
  [999.9999999, 0], [1000.0000001, 0], [3, 4], [-0.0, 0], [1e-300, 1e-300], [1500, -1500],
];
for (let i = 0; i < 1500; i++) {
  // Deterministic pseudo-random points over (and slightly beyond) the disc,
  // from the generator's own hash so the script has no other randomness.
  const h = gen.combine(0x5eedn, BigInt(i));
  densityPoints.push([(gen.unit(h, 1) * 2 - 1) * 1050, (gen.unit(h, 2) * 2 - 1) * 1050]);
}
for (let i = 0; i < 300; i++) {
  // Extra coverage of the bulge, where acceptance is highest.
  const h = gen.combine(0xb01deen, BigInt(i));
  densityPoints.push([(gen.unit(h, 1) * 2 - 1) * 60, (gen.unit(h, 2) * 2 - 1) * 60]);
}
const density = densityPoints.map(([x, y]) => [hex(x), hex(y), hex(gen.densityAt(x, y))]);

// --- the maths primitives behind the field, over the ranges the field uses --
// Lets the Rust side pin each primitive separately, so a future maths-library
// change is caught at its source rather than as a one-in-a-trillion star flip.

const sample = (salt, i, lo, hi) => lo + gen.unit(gen.combine(BigInt(salt), BigInt(i)), 0) * (hi - lo);
const mathPrimitives = { log: [], exp: [], atan2: [], hypot: [] };
for (let i = 0; i < 500; i++) {
  // log argument: max(r,1)/R_MAX*4 + 1 lies in [1.004, 5]; a wider band and a
  // cluster around 1 add margin.
  const l = i % 5 === 0 ? 1 + (sample(11, i, 0, 1) - 0.5) * 1e-5 : sample(11, i, 0.25, 8);
  mathPrimitives.log.push([hex(l), hex(Math.log(l))]);
  // exp arguments are in [-31, 0].
  const e = sample(12, i, -32, 0);
  mathPrimitives.exp.push([hex(e), hex(Math.exp(e))]);
  const x = sample(13, i, -1050, 1050);
  const y = sample(14, i, -1050, 1050);
  mathPrimitives.atan2.push([hex(y), hex(x), hex(Math.atan2(y, x))]);
  mathPrimitives.hypot.push([hex(x), hex(y), hex(Math.hypot(x, y))]);
}
const primitiveRows = Object.entries(mathPrimitives).flatMap(([fn, rows]) => rows.map((r) => [fn, ...r]));

// --- cells: full star lists -------------------------------------------------

const starRow = (s) => [s.id, hex(s.x), hex(s.y), s.spectral, hex(s.brightness), hex(s.size)];

const cells = [];
for (const seed of SEEDS) {
  for (const [x, y] of CELLS) {
    cells.push({ seed: signed(seed), x, y, stars: gen.generateCell(seed, { x, y }).map(starRow) });
  }
}

// --- patches: one fold per seed over 45 x 45 cells --------------------------
// Same fold as JavaReferenceDump.foldCatalog, so the TypeScript, Java and Rust
// generators are compared three ways over ~2000 cells per seed.

const SPECTRAL_ORDINAL = Object.fromEntries(gen.SPECTRAL_CLASSES.map((c, i) => [c.name, BigInt(i)]));
const PATCH_SPAN = 22;
const patches = SEEDS.map((seed) => {
  let h = 1125899906842597n;
  let stars = 0;
  const step = (v) => {
    h = wrap(h * 31n + v);
  };
  for (let cx = -PATCH_SPAN; cx <= PATCH_SPAN; cx++) {
    for (let cy = -PATCH_SPAN; cy <= PATCH_SPAN; cy++) {
      for (const s of gen.generateCell(seed, { x: cx, y: cy })) {
        stars++;
        step(BigInt(s.id));
        step(bitsOf(s.x));
        step(bitsOf(s.y));
        step(SPECTRAL_ORDINAL[s.spectral]);
        step(bitsOf(s.brightness));
        step(bitsOf(s.size));
      }
    }
  }
  return { seed: signed(seed), span: PATCH_SPAN, stars, catalogHash: h.toString() };
});

// --- tiles: bounding-box star lists -----------------------------------------
// The client has no tile generator of its own (it fetches tiles), so a tile is
// composed here exactly as the server defines it: the real generateCell output
// of every overlapping cell, filtered by the tile's bounding box (min-inclusive,
// max-exclusive) and sorted by unsigned id. The bbox arithmetic mirrors
// tilesPerAxis/tileSide in frontend/.../tile.service.ts.

const R_MAX = gen.CATALOG_CONSTANTS.R_MAX;
const CELL_SIZE = gen.CATALOG_CONSTANTS.CELL_SIZE;
const TILES = [
  [3, 4, 4], [3, 3, 4], [3, 0, 0], [3, 7, 3], [4, 7, 8], [5, 17, 14], [6, 31, 32], [7, 64, 63],
  [8, 130, 125], [10, 512, 511], [10, 600, 470], [12, 2050, 2040], [14, 8200, 8190], [16, 32768, 32767],
  [20, 524288, 524287],
];
const tileSeeds = [0xc0ffeen, -1n, 0x1234n];
const tileRequests = [];
for (const seed of tileSeeds) {
  for (const [level, tx, ty] of TILES) {
    tileRequests.push([seed, level, tx, ty]);
  }
  // Deep tiles are far smaller than a cell and almost always empty, so also
  // address the deep tiles that contain known stars.
  for (const [cx, cy] of [[0, 0], [3, -2], [-4, -11], [9, 9]]) {
    const star = gen.generateCell(seed, { x: cx, y: cy })[0];
    if (!star) continue;
    for (const level of [9, 12, 16, 20]) {
      const side = (2 * R_MAX) / 2 ** level;
      tileRequests.push([seed, level, Math.floor((star.x + R_MAX) / side), Math.floor((star.y + R_MAX) / side)]);
    }
  }
}
const tiles = tileRequests.map(([seed, level, tx, ty]) => {
  const side = (2 * R_MAX) / 2 ** level;
  const minX = -R_MAX + tx * side;
  const minY = -R_MAX + ty * side;
  const maxX = minX + side;
  const maxY = minY + side;
  const stars = [];
  for (let cy = Math.floor(minY / CELL_SIZE); cy <= Math.floor((maxY - 1e-9) / CELL_SIZE); cy++) {
    for (let cx = Math.floor(minX / CELL_SIZE); cx <= Math.floor((maxX - 1e-9) / CELL_SIZE); cx++) {
      for (const s of gen.generateCell(seed, { x: cx, y: cy })) {
        if (s.x >= minX && s.x < maxX && s.y >= minY && s.y < maxY) {
          stars.push(s);
        }
      }
    }
  }
  stars.sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
  return {
    seed: signed(seed),
    level,
    x: tx,
    y: ty,
    bounds: [hex(minX), hex(minY), hex(maxX), hex(maxY)],
    stars: stars.map(starRow),
  };
});

// --- galaxy shapes: large coordinates, rim cells, aggregate sampling --------
// Everything above is the `small` galaxy. The sections below pin the shape
// parameter: the scale-invariant density at huge coordinates, cells at the rim
// and the core of `large`/`colossal` (cell indices up to +-40960), star-list
// tiles at each shape's first star-list level and deeper, and the aggregate
// summary (impostors + representative stars) the server emits for coarse tiles.

const shapeTable = Object.values(gen.GALAXY_SHAPES).map((s) => ({
  name: s.name,
  scaleExp: s.scaleExp,
  rMax: hex(s.rMax),
  starListMinLevel: s.starListMinLevel,
  maxLevel: s.maxLevel,
  expectedStars: hex(s.expectedStars),
}));

const BIG_SHAPES = [gen.GALAXY_SHAPES.medium, gen.GALAXY_SHAPES.large, gen.GALAXY_SHAPES.colossal];
const shapeSeeds = [0xc0ffeen, -1n, BigInt.asIntN(64, 0xdeadbeefcafebaben)];

const shapeDensity = [];
for (const shape of BIG_SHAPES) {
  const R = shape.rMax;
  const pts = [[0, 0], [R, 0], [0, -R], [R * 0.999999, 0], [R * 1.0000001, 0], [-0.6 * R, 0.8 * R], [1, 1], [R / 2, R / 2]];
  for (let i = 0; i < 400; i++) {
    const h = gen.combine(0x5a9en, BigInt(shape.scaleExp), BigInt(i));
    pts.push([(gen.unit(h, 1) * 2 - 1) * R * 1.02, (gen.unit(h, 2) * 2 - 1) * R * 1.02]);
  }
  for (const [x, y] of pts) {
    shapeDensity.push([shape.name, hex(x), hex(y), hex(gen.densityAtShape(shape, x, y))]);
  }
}

const shapeCells = [];
for (const shape of BIG_SHAPES) {
  const half = (shape.rMax / CELL_SIZE) | 0; // cells per half axis
  const picks = [
    [0, 0], [-1, -1], [half - 1, 0], [-half, 0], [0, half - 1], [0, -half],
    [Math.floor(half * 0.7071) - 1, Math.floor(half * 0.7071) - 1], [-(half >> 1), half >> 2],
    [half >> 3, -(half >> 4)], [3, -2],
  ];
  for (let i = 0; i < 12; i++) {
    const h = gen.combine(0xce11n, BigInt(shape.scaleExp), BigInt(i));
    // Bias toward the bulge + inner arms, where cells are populated.
    const r = gen.unit(h, 1) * 0.5 * half;
    const t = gen.unit(h, 2) * 2 * Math.PI;
    picks.push([Math.floor(r * Math.cos(t)), Math.floor(r * Math.sin(t))]);
  }
  for (const seed of shapeSeeds) {
    for (const [x, y] of picks) {
      shapeCells.push({
        shape: shape.name, seed: signed(seed), x, y,
        stars: gen.generateCell(seed, { x, y }, shape).map(starRow),
      });
    }
  }
}

const boundsOf = (shape, level, tx, ty) => {
  const side = (2 * shape.rMax) / 2 ** level;
  const minX = -shape.rMax + tx * side;
  const minY = -shape.rMax + ty * side;
  return { minX, minY, maxX: minX + side, maxY: minY + side };
};
const starsInBounds = (seed, shape, b) => {
  const stars = [];
  for (let cy = Math.floor(b.minY / CELL_SIZE); cy <= Math.floor((b.maxY - 1e-9) / CELL_SIZE); cy++) {
    for (let cx = Math.floor(b.minX / CELL_SIZE); cx <= Math.floor((b.maxX - 1e-9) / CELL_SIZE); cx++) {
      for (const s of gen.generateCell(seed, { x: cx, y: cy }, shape)) {
        if (s.x >= b.minX && s.x < b.maxX && s.y >= b.minY && s.y < b.maxY) stars.push(s);
      }
    }
  }
  stars.sort((a, b2) => (BigInt(a.id) < BigInt(b2.id) ? -1 : 1));
  return stars;
};
/** Tile index at `level` of the normalised position (u, v) in [-1, 1]. */
const tileAt = (level, u, v) => {
  const n = 2 ** level;
  const idx = (w) => Math.min(n - 1, Math.max(0, Math.floor(((w + 1) / 2) * n)));
  return [idx(u), idx(v)];
};
const SPOTS = [[0.001, 0.001], [-0.001, -0.001], [0.31, 0.12], [-0.45, 0.4], [0.98, 0.02], [0.0, -0.995], [0.7, 0.7], [-0.2, -0.05]];

const shapeTiles = [];
for (const shape of BIG_SHAPES) {
  const first = shape.starListMinLevel;
  for (const seed of shapeSeeds.slice(0, 2)) {
    for (const level of [first, first + 1, first + 3, shape.maxLevel]) {
      if (level > shape.maxLevel) continue;
      for (const [u, v] of SPOTS) {
        const [tx, ty] = tileAt(level, u, v);
        const b = boundsOf(shape, level, tx, ty);
        shapeTiles.push({
          shape: shape.name, seed: signed(seed), level, x: tx, y: ty,
          bounds: [hex(b.minX), hex(b.minY), hex(b.maxX), hex(b.maxY)],
          stars: starsInBounds(seed, shape, b).map(starRow),
        });
      }
    }
  }
}

const aggregates = [];
for (const shape of Object.values(gen.GALAXY_SHAPES)) {
  for (const seed of shapeSeeds.slice(0, 1)) {
    for (let level = 0; level < shape.starListMinLevel; level++) {
      // Two footprints per level: the core, and one that walks the spot list.
      const spots = level === 0 ? [SPOTS[0]] : [SPOTS[0], SPOTS[1 + (level % (SPOTS.length - 1))]];
      for (const [u, v] of spots) {
        const [tx, ty] = tileAt(level, u, v);
        const b = boundsOf(shape, level, tx, ty);
        const a = gen.summariseAggregate(seed, shape, b);
        aggregates.push({
          shape: shape.name, seed: signed(seed), level, x: tx, y: ty,
          bounds: [hex(b.minX), hex(b.minY), hex(b.maxX), hex(b.maxY)],
          impostors: a.impostors.map((i) => [hex(i.x), hex(i.y), hex(i.weight)]),
          avgDensity: hex(a.avgDensity),
          peakDensity: hex(a.peakDensity),
          sampleCount: a.sampleCount,
          sampledCells: a.sampledCells,
          estimatedStars: hex(a.estimatedStars),
          representatives: a.representatives.map(starRow),
        });
      }
    }
  }
}

// --- write ------------------------------------------------------------------

const fixture = {
  _note:
    'GENERATED by tests/fixtures/gen_ts_vectors.mjs from the TypeScript client generator. Do not hand-edit.',
  source: tsRelPath,
  sourceSha256: createHash('sha256').update(tsSource).digest('hex'),
  constants: {
    ...gen.CATALOG_CONSTANTS,
    DENSITY_PEAK: hex(gen.DENSITY_PEAK),
    spectralClasses: gen.SPECTRAL_CLASSES.map((c) => [
      c.name, c.weight, hex(c.minB), hex(c.maxB), hex(c.minSize), hex(c.maxSize),
    ]),
  },
  mix,
  combine,
  salts,
  mathPrimitives: primitiveRows,
  density,
  cells,
  patches,
  tiles,
  shapes: shapeTable,
  shapeDensity,
  shapeCells,
  shapeTiles,
  aggregates,
};

// One compact row per array element keeps the file diffable without bloating it.
const lines = ['{'];
const keys = Object.keys(fixture);
keys.forEach((key, k) => {
  const value = fixture[key];
  const tail = k === keys.length - 1 ? '' : ',';
  if (Array.isArray(value)) {
    lines.push(`"${key}": [`);
    value.forEach((row, i) => lines.push(`  ${JSON.stringify(row)}${i === value.length - 1 ? '' : ','}`));
    lines.push(`]${tail}`);
  } else {
    lines.push(`"${key}": ${JSON.stringify(value)}${tail}`);
  }
});
lines.push('}');
const outPath = join(here, 'ts_catalog_vectors.json');
writeFileSync(outPath, lines.join('\n') + '\n');
console.log(
  `wrote ${outPath}: ${cells.length} cells, ${tiles.length} tiles, ${density.length} density points, ` +
    `${patches.length} patches, ${shapeCells.length} shape cells, ${shapeTiles.length} shape tiles, ` +
    `${aggregates.length} aggregates (node ${process.version})`,
);
