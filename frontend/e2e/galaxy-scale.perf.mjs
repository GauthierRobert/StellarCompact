#!/usr/bin/env node
/**
 * Galaxy-scale performance fly-through against a LIVE Stellar Compact server
 * (dev login on). Proves that client work is bounded by the SCREEN, not by the
 * galaxy: the same script flies a `small` (~683 stars) and a `colossal`
 * (~2.9e9 stars) galaxy and reports the two side by side.
 *
 *   node e2e/galaxy-scale.perf.mjs                      # http://127.0.0.1:8090
 *   BASE_URL=http://localhost:8080 SHAPES=small,large,colossal \
 *     VIEWPORT=1280x720 SHOTS=/tmp/shots OUT=/tmp/scale.json node e2e/galaxy-scale.perf.mjs
 *
 * Per shape it creates a match of that shape (POST /api/games {galaxyShape}),
 * opens /spectate/{id} and drives the real input path (wheel + pointer drag):
 *
 *   overview            whole galaxy on screen
 *   zoom-rim            whole galaxy -> one star at ~0.7 r_max (deepest zoom)
 *   pan-rim-deep        long pan at the deepest zoom, at the rim
 *   pan-rim-stars       long pan at the first star-list zoom, at the rim
 *   zoom-out            back out to the whole galaxy (placeholder path)
 *   zoom-core           whole galaxy -> one star near the core
 *   pan-core-stars      long pan through the dense core at star-list zoom
 *   zoom-home           whole galaxy -> the match's home system (fog lifted there)
 *   pan-aggregate       long pan at an aggregate-only zoom
 *
 * Recorded: frame time p50/p95/p99/max per phase (requestAnimationFrame
 * deltas), tiles in memory (payload LRU + mapped LRU), requests in flight, JS
 * heap over time, tile requests / aborted / bytes, and a screenshot at each LOD
 * stage. Exits non-zero if a bound is violated (cache over capacity, more
 * requests in flight than two views' worth, page errors, zoom range not reached).
 *
 * NOTE on numbers: without a GPU, Chromium rasterises WebGL on the CPU
 * (SwiftShader). Frame times are then dominated by fill-rate, not by the
 * galaxy — compare shapes against each other, not against 16.7 ms.
 */
import { mkdirSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';

// `require` honours NODE_PATH, so a globally installed Playwright works:
//   NODE_PATH=$(npm root -g) node e2e/galaxy-scale.perf.mjs
const { chromium } = createRequire(import.meta.url)('playwright');

const BASE = (process.env.BASE_URL ?? 'http://127.0.0.1:8090').replace(/\/$/, '');
const SHAPES = (process.env.SHAPES ?? 'small,colossal').split(',').map((s) => s.trim());
const [W, H] = (process.env.VIEWPORT ?? '1280x720').split('x').map(Number);
const SHOTS = process.env.SHOTS ?? '';
const OUT = process.env.OUT ?? '';
const SEED = Number(process.env.SEED ?? 20261203);
/** Two blended LOD levels, each capped at MAX_TILES_PER_VIEW (64). */
const MAX_IN_FLIGHT = 128;

const log = (m) => console.log(`[scale] ${m}`);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function pct(sorted, p) {
  if (sorted.length === 0) return 0;
  return sorted[Math.min(sorted.length - 1, Math.floor((p / 100) * sorted.length))];
}
const r1 = (v) => Math.round(v * 10) / 10;

async function api(path, init = {}) {
  const res = await fetch(BASE + path, init);
  if (!res.ok) throw new Error(`${init.method ?? 'GET'} ${path} -> ${res.status} ${await res.text()}`);
  return res.json();
}

const browser = await chromium.launch({
  args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'],
});

async function flyThrough(shapeName) {
  const { token } = await api('/api/auth/login', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ username: `scale-${Date.now().toString(36)}` }),
  });
  const game = await api('/api/games', {
    method: 'POST',
    headers: { 'content-type': 'application/json', authorization: `Bearer ${token}` },
    body: JSON.stringify({ seed: SEED, galaxyShape: shapeName }),
  });
  const geo = game.galaxy;
  log(`${shapeName}: game ${game.gameId}, rMax ${geo.rMax}, ~${geo.expectedStars.toExponential(3)} stars, star lists from level ${geo.starListMinLevel}`);

  const ctx = await browser.newContext({ viewport: { width: W, height: H } });
  const page = await ctx.newPage();
  const cdp = await ctx.newCDPSession(page);
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => {
    if (m.type() === 'error' && !/Failed to load resource|ERR_ABORTED/.test(m.text())) errors.push(m.text());
  });

  // --- network accounting (tiles vs everything) ---
  const net = { otherSeedTileRequests: 0, tileRequests: 0, tileOk: 0, tileAborted: 0, tileFailed: 0, tileBytes: 0, totalBytes: 0, open: 0, maxOpen: 0, byLevel: {} };
  /** Real stars seen in tile payloads (star lists AND aggregate representatives). */
  const seenStars = [];
  const isTile = (u) => /\/api\/galaxy\/[^/]+\/tile\//.test(u);
  page.on('request', (r) => {
    if (!isTile(r.url())) return;
    net.tileRequests++;
    if (!r.url().includes(`/api/galaxy/${game.gameSeed}/tile/`)) net.otherSeedTileRequests++;
    net.open++;
    net.maxOpen = Math.max(net.maxOpen, net.open);
    const lvl = r.url().split('/tile/')[1].split('/')[0];
    net.byLevel[lvl] = (net.byLevel[lvl] ?? 0) + 1;
  });
  page.on('requestfailed', (r) => {
    if (!isTile(r.url())) return;
    net.open--;
    if (/ABORTED/i.test(r.failure()?.errorText ?? '')) net.tileAborted++;
    else net.tileFailed++;
  });
  page.on('requestfinished', async (r) => {
    let size = 0;
    try {
      const s = await r.sizes();
      size = s.responseBodySize + s.responseHeadersSize;
    } catch {
      /* page closed */
    }
    net.totalBytes += size;
    if (!isTile(r.url())) return;
    net.open--;
    net.tileOk++;
    net.tileBytes += size;
  });
  page.on('response', async (res) => {
    // Only this match's galaxy: the shell may draw a default seed before the
    // match summary arrives.
    if (!res.url().includes(`/api/galaxy/${game.gameSeed}/tile/`) || res.status() !== 200) return;
    try {
      const body = await res.json();
      for (const s of body.stars ?? []) {
        seenStars.push({ x: s.x, y: s.y, level: body.level });
      }
      if (seenStars.length > 20000) seenStars.splice(0, seenStars.length - 20000);
    } catch {
      /* aborted mid-body */
    }
  });

  // --- in-page frame-time probe ---
  await page.addInitScript(() => {
    window.__phase = 'load';
    window.__frames = {};
    let last = performance.now();
    const tick = (t) => {
      const dt = t - last;
      last = t;
      (window.__frames[window.__phase] ??= []).push(dt);
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  });

  await page.goto(`${BASE}/spectate/${game.gameId}?diag=1`, { waitUntil: 'domcontentloaded' });
  await page.waitForSelector('canvas');
  await page.waitForFunction(() => typeof window.__stellarCamera === 'function' && typeof window.__stellarTiles === 'function');
  await page.waitForFunction((r) => window.__stellarCamera().rMax === r, geo.rMax, { timeout: 15000 });

  const cam = () => page.evaluate(() => window.__stellarCamera());
  const diag = () => page.evaluate(() => window.__stellarTiles());
  const setPhase = (p) => page.evaluate((v) => (window.__phase = v), p);

  // --- time series sampler (heap, caches, in-flight) ---
  const series = [];
  const t0 = Date.now();
  const peaks = { payloadTiles: 0, mappedTiles: 0, cachedPrimitives: 0, inFlight: 0, viewTiles: 0, viewStars: 0, viewAggregates: 0, heapMB: 0 };
  let sampling = true;
  let phaseName = 'load';
  const sampler = (async () => {
    while (sampling) {
      try {
        const [d, c, heap] = await Promise.all([diag(), cam(), cdp.send('Runtime.getHeapUsage')]);
        const heapMB = heap.usedSize / 1048576;
        series.push({ t: (Date.now() - t0) / 1000, phase: phaseName, z: r1(c.z), level: d.primaryLevel ?? null, heapMB: r1(heapMB), payloadTiles: d.payloadTiles, mappedTiles: d.mappedTiles, primitives: d.cachedPrimitives, inFlight: d.inFlight });
        for (const k of Object.keys(peaks)) {
          const v = k === 'heapMB' ? heapMB : (d[k] ?? 0);
          if (v > peaks[k]) peaks[k] = v;
        }
      } catch {
        /* navigation / closing */
      }
      await sleep(250);
    }
  })();

  let shotNo = 0;
  const shots = [];
  async function shot(name) {
    if (!SHOTS) return;
    const prev = phaseName;
    await setPhase('screenshot');
    mkdirSync(SHOTS, { recursive: true });
    const c = await cam();
    const d = await diag();
    const file = `${SHOTS}/${shapeName}-${String(++shotNo).padStart(2, '0')}-${name}.png`;
    await page.screenshot({ path: file });
    shots.push({ file, z: r1(c.z), level: d.primaryLevel, secondary: d.secondaryLevel, viewStars: d.viewStars, viewAggregates: d.viewAggregates });
    await setPhase(prev);
  }
  async function phase(name) {
    phaseName = name;
    await setPhase(name);
  }
  /** Wait until the camera has eased to its target and no tile is on the wire. */
  async function settle(maxMs = 6000) {
    const until = Date.now() + maxMs;
    let quiet = 0;
    while (Date.now() < until) {
      const [c, d] = await Promise.all([cam(), diag()]);
      quiet = Math.abs(c.z - c.tz) < 1e-3 && d.inFlight === 0 ? quiet + 1 : 0;
      if (quiet >= 3) return;
      await sleep(80);
    }
  }
  const toScreen = (c, wx, wy) => ({ x: (wx - c.x) * c.scale + c.cssWidth / 2, y: (wy - c.y) * c.scale + c.cssHeight / 2 });
  const canvasBox = await page.locator('canvas').first().boundingBox();
  const centre = { x: canvasBox.x + canvasBox.width / 2, y: canvasBox.y + canvasBox.height / 2 };
  const onCanvas = (p) => page.evaluate(([x, y]) => document.elementFromPoint(x, y)?.tagName === 'CANVAS', [p.x, p.y]);

  /** Wheel-zoom toward `targetZ` with the cursor at page point `at` (one notch per frame-ish). */
  async function zoomTo(targetZ, at, onStep) {
    await page.mouse.move(at.x, at.y);
    for (let i = 0; i < 400; i++) {
      const c = await cam();
      const left = targetZ - c.tz;
      if (Math.abs(left) < 0.02) break;
      // 0.0018 z per wheel pixel, clamped to 0.26 per event by the component.
      const dz = Math.max(-0.26, Math.min(0.26, left));
      await page.mouse.wheel(0, -dz / 0.0018);
      await sleep(34);
      if (onStep) await onStep(c);
    }
    await settle();
  }
  /** Drag-pan by (dx, dy) CSS px per drag, `drags` times (a long pan in one direction). */
  async function pan(dx, dy, drags) {
    for (let i = 0; i < drags; i++) {
      const from = { x: centre.x - dx / 2, y: centre.y - dy / 2 };
      await page.mouse.move(from.x, from.y);
      await page.mouse.down();
      for (let s = 1; s <= 16; s++) {
        await page.mouse.move(from.x + (dx * s) / 16, from.y + (dy * s) / 16);
        await sleep(16);
      }
      await page.mouse.up();
      await sleep(120);
    }
    await settle();
  }
  /** Pan (bounded drags, re-measured each time) until world point (wx, wy) is mid-screen. */
  async function centreOn(wx, wy) {
    for (let i = 0; i < 40; i++) {
      const c = await cam();
      const o = toScreen(c, wx, wy);
      const dx = centre.x - (o.x + canvasBox.x);
      const dy = centre.y - (o.y + canvasBox.y);
      const dist = Math.hypot(dx, dy);
      if (dist < 12) return;
      const k = Math.min(1, 450 / dist);
      await pan(dx * k, dy * k, 1);
      await sleep(400); // let any fling momentum die out
    }
  }
  /** The seen star nearest to a world point (optionally restricted). */
  function nearestStar(wx, wy, ok = () => true) {
    let best = null;
    let bd = Infinity;
    for (const s of seenStars) {
      if (!ok(s)) continue;
      const d = (s.x - wx) ** 2 + (s.y - wy) ** 2;
      if (d < bd) {
        bd = d;
        best = s;
      }
    }
    return best;
  }

  const c0 = await cam();
  const zMax = c0.zMax;
  // Camera exponent at which the nominal tile level is the first star-list level.
  const zStars = geo.starListMinLevel - 3;
  const stages = [...new Set([0, 0.25, 0.45, 0.62, 0.8, 1].map((f) => r1(f * zMax)))];

  /**
   * Dive from the whole galaxy to a single star near world point (wx, wy):
   * zoom with the cursor on the point until star lists resolve, re-aim at the
   * nearest REAL star seen in the tiles, then zoom to the deepest level on it.
   */
  async function diveTo(label, wx, wy, fixedStar = null) {
    let c = await cam();
    let at = toScreen(c, wx, wy);
    at = { x: at.x + canvasBox.x, y: at.y + canvasBox.y };
    if (!(await onCanvas(at))) throw new Error(`${label}: target is not over the canvas`);
    let nextStage = 1;
    let sawStarList = false;
    const onStep = async (cc) => {
      const d = await diag();
      if (!sawStarList && d.primaryLevel !== null && d.primaryLevel >= geo.starListMinLevel) {
        sawStarList = true;
        await settle(3000);
        await shot(`${label}-first-star-list`);
      }
      if (nextStage < stages.length - 1 && cc.z >= stages[nextStage]) {
        nextStage++;
        await settle(3000);
        await shot(`${label}-z${Math.round(cc.z)}`);
      }
    };
    // 1) to just past the first star-list zoom, anchored on the world point.
    await zoomTo(Math.min(zMax, zStars + 2.5), at, onStep);
    // 2) re-aim at the nearest real star and finish the dive on it.
    c = await cam();
    const here = { x: c.x + (at.x - canvasBox.x - c.cssWidth / 2) / c.scale, y: c.y + (at.y - canvasBox.y - c.cssHeight / 2) / c.scale };
    const star = fixedStar ?? nearestStar(here.x, here.y);
    if (!star) throw new Error(`${label}: no star seen near the target`);
    // Cursor-anchored zoom eases, so the anchor is good to a few pixels per
    // step — at the deepest zoom the whole screen is a fraction of a world
    // unit. Dive in stages of two levels, re-aiming at the star each time.
    let aim = centre;
    for (let stage = 0; stage < 40; stage++) {
      c = await cam();
      const sp = toScreen(c, star.x, star.y);
      aim = { x: sp.x + canvasBox.x, y: sp.y + canvasBox.y };
      if (!(await onCanvas(aim))) {
        // Off-screen or under the HUD: bring it to the centre first.
        await centreOn(star.x, star.y);
        c = await cam();
        const sp2 = toScreen(c, star.x, star.y);
        aim = { x: sp2.x + canvasBox.x, y: sp2.y + canvasBox.y };
      }
      if (zMax - c.tz < 0.02) break;
      await zoomTo(Math.min(zMax, c.tz + 2), aim, onStep);
    }
    c = await cam();
    const fin = toScreen(c, star.x, star.y);
    await shot(`${label}-single-star-zmax`);
    return { star, z: c.z, starScreen: { x: r1(fin.x), y: r1(fin.y) }, cursor: { x: r1(aim.x - canvasBox.x), y: r1(aim.y - canvasBox.y) }, originDriftPx: r1(Math.hypot(c.x - c.originX, c.y - c.originY) * c.scale), radiusFrac: Number((Math.hypot(star.x, star.y) / geo.rMax).toFixed(4)) };
  }

  // ---------------------------------------------------------------- fly-through
  await settle(8000);
  await phase('overview');
  await zoomTo(0, centre);
  // Centre the galaxy: the spectator frames the playable region on load.
  await centreOn(0, 0);
  await sleep(1500); // steady-state frames with the whole galaxy on screen
  await shot('overview');

  await phase('zoom-rim');
  // ~0.7 r_max, up and to the right of the core (clear of the side panels).
  const rimAngle = -Math.PI * 0.39;
  const rim = await diveTo('rim', 0.7 * geo.rMax * Math.cos(rimAngle), 0.7 * geo.rMax * Math.sin(rimAngle));

  await phase('pan-rim-deep');
  await pan(-420, 90, 6);
  await shot('rim-deep-after-pan');

  await phase('pan-rim-stars');
  await zoomTo(Math.min(zMax, zStars + 1.5), centre);
  await pan(-520, -60, 6);
  await shot('rim-star-list-after-pan');

  await phase('zoom-out');
  await zoomTo(0, centre);
  await centreOn(0, 0);
  await shot('overview-again');

  await phase('zoom-core');
  const core = await diveTo('core', 0.035 * geo.rMax, -0.02 * geo.rMax);

  await phase('pan-core-stars');
  await zoomTo(Math.min(zMax, zStars + 1.5), centre);
  await pan(-520, 140, 6);
  await shot('core-star-list-after-pan');

  // The playable region: the only place the fog-of-war veil is lifted at system
  // zoom, so this is the dive that shows a resolved, lit system at max zoom.
  await phase('zoom-home');
  await zoomTo(0, centre);
  await centreOn(0, 0);
  const overlay = await api(`/api/galaxy/${game.gameId}/overlay?bbox=${-geo.rMax},${-geo.rMax},${geo.rMax},${geo.rMax}&sinceTick=0`);
  const homeSys = overlay.systems.find((x) => x.owner) ?? overlay.systems[0];
  const home = await diveTo('home', homeSys.x, homeSys.y, { x: homeSys.x, y: homeSys.y });

  await phase('pan-aggregate');
  await zoomTo(Math.max(1, Math.min(zStars - 3, zMax * 0.25)), centre);
  await pan(480, -120, 6);
  await shot('aggregate-after-pan');

  await phase('idle');
  await settle();
  await sleep(1000);
  sampling = false;
  await sampler;

  // ------------------------------------------------------------------- results
  const frames = await page.evaluate(() => window.__frames);
  const finalDiag = await diag();
  const frameStats = {};
  const all = [];
  for (const [name, list] of Object.entries(frames)) {
    if (name === 'load' || name === 'screenshot' || name === 'idle') continue;
    const sorted = [...list].sort((a, b) => a - b);
    all.push(...list);
    frameStats[name] = { frames: list.length, p50: r1(pct(sorted, 50)), p95: r1(pct(sorted, 95)), p99: r1(pct(sorted, 99)), max: r1(sorted[sorted.length - 1] ?? 0) };
  }
  all.sort((a, b) => a - b);
  frameStats.ALL = { frames: all.length, p50: r1(pct(all, 50)), p95: r1(pct(all, 95)), p99: r1(pct(all, 99)), max: r1(all[all.length - 1] ?? 0) };
  const heaps = series.map((s) => s.heapMB);
  const result = {
    shape: shapeName,
    viewport: `${W}x${H}`,
    galaxy: geo,
    zMax,
    frameStats,
    peaks: { ...peaks, heapMB: r1(peaks.heapMB) },
    heapMB: { start: heaps[0], end: heaps[heaps.length - 1], min: Math.min(...heaps), max: Math.max(...heaps) },
    capacity: { mapped: finalDiag.mappedCapacity },
    net: { ...net, tileKB: r1(net.tileBytes / 1024), totalKB: r1(net.totalBytes / 1024) },
    seconds: r1((Date.now() - t0) / 1000),
    rim,
    core,
    home,
    shots,
    errors,
    series,
  };

  // ------------------------------------------------------------------- bounds
  const fail = [];
  if (errors.length) fail.push(`page errors: ${errors.join(' | ')}`);
  if (Math.abs(rim.z - zMax) > 0.05 || Math.abs(core.z - zMax) > 0.05) fail.push('deepest zoom not reached');
  if (peaks.mappedTiles > finalDiag.mappedCapacity) fail.push(`mapped tiles ${peaks.mappedTiles} over capacity`);
  if (peaks.payloadTiles > 256) fail.push(`payload tiles ${peaks.payloadTiles} over capacity`);
  if (net.maxOpen > MAX_IN_FLIGHT) fail.push(`${net.maxOpen} tile requests in flight`);
  if (net.tileFailed > 0) fail.push(`${net.tileFailed} tile requests failed`);
  // The star the dive was anchored on must still be under the cursor at max zoom.
  for (const [n, d] of [['rim', rim], ['core', core], ['home', home]]) {
    if (Math.hypot(d.starScreen.x - d.cursor.x, d.starScreen.y - d.cursor.y) > 24) fail.push(`${n}: star drifted off the zoom anchor`);
  }
  result.violations = fail;
  await ctx.close();
  return result;
}

const results = [];
let exit = 0;
try {
  for (const s of SHAPES) {
    const r = await flyThrough(s);
    results.push(r);
    if (r.violations.length) exit = 1;
  }
} catch (e) {
  console.error(`[scale] FAILED: ${e.stack ?? e}`);
  exit = 1;
} finally {
  await browser.close();
}

// ------------------------------------------------------------------- report
const col = (v, w = 12) => String(v).padStart(w);
console.log('\n=== galaxy-scale fly-through ===');
console.log(`viewport ${W}x${H}, software GL (SwiftShader) unless a GPU is present\n`);
console.log(['metric'.padEnd(34), ...results.map((r) => col(r.shape))].join(''));
const row = (label, f) => console.log([label.padEnd(34), ...results.map((r) => col(f(r)))].join(''));
row('expected stars', (r) => r.galaxy.expectedStars.toExponential(2));
row('zoom range (zMax)', (r) => r.zMax);
row('run time s', (r) => r.seconds);
row('frames', (r) => r.frameStats.ALL.frames);
row('frame ms p50', (r) => r.frameStats.ALL.p50);
row('frame ms p95', (r) => r.frameStats.ALL.p95);
row('frame ms p99', (r) => r.frameStats.ALL.p99);
row('frame ms max', (r) => r.frameStats.ALL.max);
row('tiles in memory peak (payload)', (r) => r.peaks.payloadTiles);
row('tiles in memory peak (mapped)', (r) => r.peaks.mappedTiles);
row('stars+impostors cached peak', (r) => r.peaks.cachedPrimitives);
row('stars in one view peak', (r) => r.peaks.viewStars);
row('impostors in one view peak', (r) => r.peaks.viewAggregates);
row('tiles in one view peak', (r) => r.peaks.viewTiles);
row('requests in flight peak', (r) => r.net.maxOpen);
row('tile requests', (r) => r.net.tileRequests);
row('  of which for another seed', (r) => r.net.otherSeedTileRequests);
row('tile requests aborted', (r) => r.net.tileAborted);
row('tile KB fetched', (r) => r.net.tileKB);
row('total KB fetched', (r) => r.net.totalKB);
row('JS heap MB start', (r) => r.heapMB.start);
row('JS heap MB peak', (r) => r.heapMB.max);
row('JS heap MB end', (r) => r.heapMB.end);
for (const r of results) {
  console.log(`\n--- ${r.shape}: frame ms per phase (p50 / p95 / p99 / max, frames) ---`);
  for (const [name, s] of Object.entries(r.frameStats)) {
    console.log(`  ${name.padEnd(18)} ${col(s.p50, 7)} ${col(s.p95, 7)} ${col(s.p99, 7)} ${col(s.max, 8)} ${col(s.frames, 7)}`);
  }
  console.log(`  rim star at ${r.rim.radiusFrac} r_max, z ${r1(r.rim.z)}, float-origin drift ${r.rim.originDriftPx}px; core star at ${r.core.radiusFrac} r_max`);
  console.log(`  tile requests by level: ${JSON.stringify(r.net.byLevel)}`);
  for (const s of r.shots) console.log(`  shot z=${s.z} level=${s.level}${s.secondary == null ? '' : '+' + s.secondary} stars=${s.viewStars} impostors=${s.viewAggregates} ${s.file}`);
  if (r.violations.length) console.log(`  VIOLATIONS: ${r.violations.join('; ')}`);
}
if (OUT) {
  writeFileSync(OUT, JSON.stringify(results, null, 1));
  console.log(`\nfull results (incl. heap/tile time series): ${OUT}`);
}
process.exit(exit);
