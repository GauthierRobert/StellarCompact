#!/usr/bin/env node
/**
 * Memory-growth check: watch one live match as its seat owner for DURATION_S
 * seconds (default 300), forcing a GC and sampling the JS heap + DOM node
 * count every SAMPLE_S seconds (default 30). Fails when the heap grows by more
 * than MAX_GROWTH_MB (default 8) between the first settled sample and the last.
 *
 *   NODE_PATH=$(npm root -g) node e2e/heap.mjs
 */
import { createRequire } from 'node:module';
const { chromium } = createRequire(import.meta.url)('playwright');

const BASE = (process.env.BASE_URL ?? 'http://localhost:8080').replace(/\/$/, '');
const DURATION_S = Number(process.env.DURATION_S ?? 300);
const SAMPLE_S = Number(process.env.SAMPLE_S ?? 30);
const MAX_GROWTH_MB = Number(process.env.MAX_GROWTH_MB ?? 8);

const browser = await chromium.launch({
  args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'],
});
try {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const page = await ctx.newPage();
  const api = ctx.request;
  const user = `heap-${Date.now().toString(36)}`;
  const { token } = await (await api.post(`${BASE}/api/auth/login`, { data: { username: user } })).json();
  const auth = { Authorization: `Bearer ${token}` };
  const game = await (
    await api.post(`${BASE}/api/games`, {
      headers: auth,
      data: { factionCount: 6, seats: ['SCRIPTED', 'AGGRESSIVE', 'SCRIPTED', 'AGGRESSIVE', 'SCRIPTED', 'SCRIPTED'], tickIntervalMs: 1000, balanceProfile: 'small-default' },
    })
  ).json();
  await api.post(`${BASE}/api/games/${game.gameId}/factions`, { headers: auth, data: { personaPreset: 'expansionist', goals: [], hardConstraints: [], modelTier: 'SMALL' } });
  await api.post(`${BASE}/api/games/${game.gameId}/start`, { headers: auth });

  await page.goto(`${BASE}/login`);
  await page.fill('#username-input', user);
  await page.keyboard.press('Enter');
  await page.waitForURL((u) => !u.pathname.startsWith('/login'));
  await page.goto(`${BASE}/spectate/${game.gameId}`);
  await page.waitForSelector('app-match-strip');

  const cdp = await ctx.newCDPSession(page);
  const sample = async () => {
    await cdp.send('HeapProfiler.collectGarbage');
    const { usedSize } = await cdp.send('Runtime.getHeapUsage');
    const { nodes } = await cdp.send('Memory.getDOMCounters');
    const tick = await page.evaluate(() => /T(\d+)/.exec(document.querySelector('app-match-strip .tick-n')?.textContent ?? '')?.[1] ?? '?');
    const events = await page.evaluate(() => document.querySelector('app-event-bar .count')?.textContent ?? '?');
    return { mb: usedSize / 1048576, nodes, tick, events };
  };

  const samples = [];
  for (let t = 0; t <= DURATION_S; t += SAMPLE_S) {
    if (t > 0) await page.waitForTimeout(SAMPLE_S * 1000);
    const s = await sample();
    samples.push(s);
    console.log(`[heap] t=${String(t).padStart(3)}s  heap=${s.mb.toFixed(2)} MB  dom=${s.nodes}  tick=${s.tick}  events=${s.events}`);
  }
  // The first sample is taken before tiles/panels settle; compare from the second.
  const base = samples[Math.min(1, samples.length - 1)];
  const last = samples[samples.length - 1];
  const growth = last.mb - base.mb;
  console.log(`[heap] growth after settle: ${growth.toFixed(2)} MB, DOM nodes ${base.nodes} -> ${last.nodes}`);
  if (growth > MAX_GROWTH_MB) {
    console.error(`[heap] FAIL: heap grew more than ${MAX_GROWTH_MB} MB`);
    process.exitCode = 1;
  } else {
    console.log('[heap] PASS');
  }
} finally {
  await browser.close();
}
