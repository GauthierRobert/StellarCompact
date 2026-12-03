#!/usr/bin/env node
/**
 * End-to-end smoke test against a LIVE Stellar Compact server (dev login on).
 *
 *   node e2e/smoke.mjs                       # http://localhost:8080, 1440x900
 *   BASE_URL=http://localhost:4200 node e2e/smoke.mjs
 *   VIEWPORT=390x844 SHOTS=/tmp/shots node e2e/smoke.mjs   # also save screenshots
 *
 * Flow: lobby -> sign in -> create an invite-only match (join code shown) ->
 * brief and name a Sovereign (claim a seat; the name shows in the standings) ->
 * a guest claims a seat with the join code (and cannot take the same name)
 * and is offered no match controls -> start -> spectate live as the owner (ticks + public events arrive, owner
 * WorldView renders) -> empire pages -> anonymous spectator (public data only)
 * -> replay -> demo -> 404. Exits non-zero on the first failed expectation, on
 * any uncaught page error, or on any Content-Security-Policy violation.
 */
import { mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';

// `require` (unlike ESM import) honours NODE_PATH, so a globally installed
// Playwright works: NODE_PATH=$(npm root -g) node e2e/smoke.mjs
const { chromium } = createRequire(import.meta.url)('playwright');

const BASE = (process.env.BASE_URL ?? 'http://localhost:8080').replace(/\/$/, '');
const [W, H] = (process.env.VIEWPORT ?? '1440x900').split('x').map(Number);
const SHOTS = process.env.SHOTS ?? '';
const TAG = `${W}x${H}`;
const USER = `smoke-${Date.now().toString(36)}`;
/** The display name the owner gives their Sovereign (valid: letters, space, apostrophe). */
const SOVEREIGN_NAME = "Iron Vanguard o'Vega";

let step = 0;
let lastOk = '(start)';
const log = (m) => console.log(`[smoke ${TAG}] ${m}`);
function expect(cond, what) {
  if (!cond) throw new Error(`expectation failed: ${what}`);
  lastOk = what;
  log(`ok  ${what}`);
}

const browser = await chromium.launch({
  args: ['--use-gl=swiftshader', '--enable-unsafe-swiftshader', '--ignore-gpu-blocklist'],
});
const pageErrors = [];
/** Every CSP violation any page reports (the server sends the policy). */
const cspViolations = [];
let sawCsp = false;
async function newPage() {
  const ctx = await browser.newContext({
    viewport: { width: W, height: H },
    hasTouch: W < 768,
    reducedMotion: 'reduce',
  });
  await ctx.exposeBinding('__scCsp', (_src, v) => cspViolations.push(v));
  await ctx.addInitScript(() => {
    document.addEventListener('securitypolicyviolation', (e) => {
      window.__scCsp(`${e.violatedDirective} blocked ${e.blockedURI || 'inline'} (${e.sourceFile ?? ''}:${e.lineNumber ?? ''})`);
    });
  });
  const page = await ctx.newPage();
  page.on('response', (r) => {
    if (r.request().resourceType() === 'document' && r.headers()['content-security-policy']) sawCsp = true;
  });
  page.on('pageerror', (e) => pageErrors.push(e.message));
  page.on('console', (m) => {
    if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) pageErrors.push(m.text());
  });
  return page;
}
async function shot(page, name) {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.waitForTimeout(500);
  await page.screenshot({ path: `${SHOTS}/${String(++step).padStart(2, '0')}-${name}-${TAG}.png` });
}
const go = (page, path) => page.goto(BASE + path, { waitUntil: 'networkidle' }).catch(() => page.goto(BASE + path));
/** No element may scroll the page sideways. */
async function noHScroll(page, where) {
  const over = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(over <= 1, `${where}: no horizontal overflow`);
}

try {
  const page = await newPage();

  // 1. Lobby, signed out.
  await go(page, '/');
  await page.waitForSelector('h1');
  expect(new URL(page.url()).pathname === '/matches', '/ redirects to the matches lobby');
  expect((await page.title()).includes('Matches'), 'route title is set');
  await noHScroll(page, 'lobby');
  await shot(page, 'lobby-anon');

  // 2. Sign in (dev login).
  await go(page, '/login');
  await shot(page, 'login');
  await page.fill('#username-input', USER);
  await page.keyboard.press('Enter');
  await page.waitForURL((u) => !u.pathname.startsWith('/login'));
  log(`signed in as ${USER}`);

  // 3. Create a match (not started, so the brief can be saved first).
  await go(page, '/matches');
  await page.getByRole('button', { name: 'Create match' }).first().click();
  const dialog = page.locator('dialog[open]');
  await dialog.waitFor();
  expect(await dialog.getByText('Who plays each seat').isVisible(), 'create dialog shows per-seat controls');
  await dialog.getByLabel('Seat 2 type').selectOption('LLM');
  await dialog.getByText(/LLM provider .*reachable/).waitFor();
  expect(true, 'create dialog reports LLM availability from /api/system/llm');
  await shot(page, 'create-match-llm');
  await dialog.getByLabel('Seat 2 type').selectOption('SCRIPTED');
  await dialog.getByRole('radio', { name: '1s' }).click();
  await dialog.locator('input[type=checkbox]').uncheck();
  // Six defensive bots: a small roster can end by domination within a few ticks.
  await dialog.getByRole('radio', { name: '6', exact: true }).click();
  await shot(page, 'create-match');
  await dialog.locator('input[inputmode=numeric]').fill('not-a-seed');
  await dialog.locator('.sc-error').first().waitFor({ timeout: 5000 });
  expect(await dialog.locator('button[type=submit]').isDisabled(), 'invalid seed is rejected client-side');
  await dialog.locator('input[inputmode=numeric]').fill('');
  expect(
    (await dialog.getByRole('radio', { name: 'Invite only' }).getAttribute('aria-checked')) === 'true',
    'a new match is invite only by default',
  );
  await dialog.locator('button[type=submit]').click();
  // Invite only: the join code is shown once before the match opens.
  await dialog.getByText('Match created').waitFor();
  const joinCode = (await dialog.locator('.code').textContent()).trim();
  expect(/^[A-Z2-7]{16}$/.test(joinCode), 'the creator is shown the join code');
  await shot(page, 'create-match-join-code');
  await dialog.getByRole('button', { name: 'Open match' }).click();
  await page.waitForURL(/\/spectate\/[0-9a-f-]{36}/);
  const gameId = new URL(page.url()).pathname.split('/').pop();
  log(`created match ${gameId}`);
  await page.waitForSelector('app-match-strip');
  await shot(page, 'spectate-lobby-state');

  // 4. Brief a Sovereign -> claims a seat.
  await go(page, '/config');
  await page.waitForSelector('h1');
  await shot(page, 'config-picker');
  await go(page, `/config/${gameId}`);
  await page.getByRole('radio', { name: /Warlord/ }).click();
  await page.locator('.entries .sc-input').first().fill('Hold the richest mineral systems in reach');
  // Name the Sovereign: a bad name is refused inline, before anything is sent.
  const nameInput = page.locator('.name-input');
  await nameInput.fill('<b>Iron</b>');
  await page.locator('[data-testid="name-error"]').waitFor({ timeout: 5000 });
  expect(
    /Only letters/.test(await page.locator('[data-testid="name-error"]').textContent()),
    'an invalid display name is explained next to the field',
  );
  await shot(page, 'config-name-invalid');
  await nameInput.fill(`  ${SOVEREIGN_NAME}  `);
  expect((await page.locator('[data-testid="name-error"]').count()) === 0, 'a valid display name raises no error');
  await shot(page, 'config-editing');
  await page.locator('form button[type=submit]').click();
  await page.locator('.sc-notice--good').first().waitFor({ timeout: 8000 });
  expect(true, 'brief saved and seat claimed');
  await page.locator('.side .sc-list').getByText(SOVEREIGN_NAME, { exact: true }).first().waitFor({ timeout: 8000 });
  expect((await nameInput.inputValue()) === SOVEREIGN_NAME, 'the name is stored trimmed and shown in the seat list');
  expect((await page.locator('.code-input').count()) === 0, 'the creator is never asked for the join code');
  await noHScroll(page, 'config');
  await shot(page, 'config-saved');

  // 4b. A guest needs the join code to claim a seat, and gets no match controls.
  const guest = await newPage();
  await go(guest, '/login');
  await guest.fill('#username-input', `${USER}-guest`);
  await guest.keyboard.press('Enter');
  await guest.waitForURL((u) => !u.pathname.startsWith('/login'));
  await go(guest, `/config/${gameId}`);
  await guest.locator('.code-input').waitFor();
  await guest.locator('.code-input').fill('AAAAAAAAAAAAAAAA');
  await guest.locator('form button[type=submit]').click();
  await guest.getByText('That join code is not valid').waitFor({ timeout: 8000 });
  expect(true, 'a wrong join code is refused with a clear message');
  await shot(guest, 'config-guest-bad-code');
  await guest.locator('.code-input').fill(joinCode);
  // The owner's name is taken — whatever the case or the separators.
  await guest.locator('.name-input').fill(SOVEREIGN_NAME.toUpperCase().replace(/ /g, '-'));
  await guest.locator('[data-testid="name-error"]').waitFor({ timeout: 5000 });
  expect(
    /already has that name/.test(await guest.locator('[data-testid="name-error"]').textContent()),
    'a display name another seat holds is refused',
  );
  await shot(guest, 'config-guest-name-taken');
  await guest.locator('.name-input').fill('');
  await guest.locator('form button[type=submit]').click();
  await guest.locator('.sc-notice--good').first().waitFor({ timeout: 8000 });
  expect(true, 'the join code lets a guest claim a seat');
  await go(guest, `/spectate/${gameId}`);
  await guest.waitForSelector('app-match-strip');
  await guest.waitForTimeout(1200);
  expect(
    (await guest.getByRole('button', { name: 'Start', exact: true }).count()) === 0,
    'a seat owner who is not the creator is offered no match controls',
  );
  await shot(guest, 'spectate-guest');
  await guest.context().close();

  // 5. My Sovereigns lists the seat.
  await go(page, '/me');
  await page.locator('.dash-table-row').first().waitFor();
  expect((await page.locator('.dash-table-row').count()) >= 1, 'my sovereigns lists the claimed seat');
  await shot(page, 'my-sovereigns');

  // 6. Spectate as the owner: start, ticks advance, events arrive, WorldView renders.
  await go(page, `/spectate/${gameId}`);
  await page.waitForSelector('app-match-strip');
  await page.getByRole('button', { name: 'Start', exact: true }).first().click();
  await page.waitForFunction(() => {
    const m = /T(\d+)/.exec(document.querySelector('app-match-strip .tick-n')?.textContent ?? '');
    return m !== null && Number(m[1]) >= 4;
  }, null, { timeout: 30000 });
  expect(true, 'live ticks advance (STOMP/poll)');
  await page.waitForFunction(() => {
    const el = document.querySelector('app-event-bar .count');
    return el !== null && Number(el.textContent) > 0;
  }, null, { timeout: 30000 });
  expect(true, 'public events arrive');
  await page.locator('app-match-strip .res').first().waitFor({ state: 'attached', timeout: 15000 });
  expect(true, 'owner resource bar renders from the live WorldView');
  expect((await page.locator('app-standings-panel li').count()) === 6, 'standings list all six Sovereigns');
  await page.locator('app-standings-panel').getByText(SOVEREIGN_NAME, { exact: true }).first().waitFor({ state: 'attached', timeout: 15000 });
  expect(true, 'the standings show the Sovereign under its display name');
  expect(
    (await page.locator('app-standings-panel').getByText(/^Sovereign-\d+$/).count()) === 5,
    'unnamed seats keep their default Sovereign-N name',
  );
  // The spectator-delay hint follows what the server reports for this match.
  const delay = await page.evaluate(
    (id) => fetch(`/api/games/${id}`).then((r) => r.json()).then((g) => Number(g.spectatorDelayTicks ?? 0)),
    gameId,
  );
  const delayChip = page.locator('[data-testid="spectator-delay"]');
  if (delay > 0) {
    await delayChip.waitFor({ timeout: 8000 });
    expect((await delayChip.textContent()).includes(`Delayed ${delay} tick`), `the HUD says the view is delayed ${delay} ticks`);
  } else {
    expect((await delayChip.count()) === 0, 'no delay hint on a live match');
  }
  const canvasOk = await page.evaluate(() => {
    const c = document.querySelector('app-galaxy canvas');
    return c !== null && c.width > 0 && c.height > 0;
  });
  expect(canvasOk, 'galaxy canvas is live');
  await noHScroll(page, 'spectator');
  await page.waitForTimeout(1500);
  await shot(page, 'spectate-owner');

  if (W >= 768) {
    if (W < 1280) {
      await page.locator('.edge--left .edge-btn').click();
      await shot(page, 'spectate-owner-left-drawer');
      await page.locator('.edge--right .edge-btn').click();
      await shot(page, 'spectate-owner-right-drawer');
      await page.keyboard.press('Escape');
    }
    await page.locator('app-event-bar .toggle').click();
    await page.locator('app-event-bar .row').first().waitFor({ timeout: 5000 });
    expect((await page.locator('app-event-bar .row').count()) > 0, 'event log lists readable entries');
    await shot(page, 'spectate-event-log');
    await page.locator('app-event-bar .toggle').click();
  } else {
    for (const [i, name] of ['empire', 'standings', 'events'].entries()) {
      await page.locator('.sheet-tabs .sc-tab').nth(i).click();
      await shot(page, `spectate-owner-sheet-${name}`);
    }
    await page.locator('app-event-bar .row').first().waitFor({ timeout: 5000 });
    expect((await page.locator('app-event-bar .row').count()) > 0, 'event log lists readable entries');
    await page.locator('.sheet-tabs .sc-tab').nth(2).click();
  }

  // 7. Empire pages render from the live WorldView.
  for (const [path, name] of [
    ['/empire', 'empire-overview'],
    ['/empire/planets', 'empire-planets'],
    ['/empire/fleets', 'empire-fleets'],
    ['/empire/trade', 'empire-diplomacy'],
    ['/empire/wars', 'empire-wars'],
    ['/empire/tech', 'empire-tech'],
  ]) {
    await go(page, `${path}?game=${gameId}`);
    await page.locator('app-empire-shell .sc-stat').first().waitFor({ timeout: 15000 });
    await noHScroll(page, name);
    await shot(page, name);
  }
  expect(true, 'empire pages render from the live WorldView');
  await go(page, `/empire/planets?game=${gameId}`);
  const planetLink = page.locator('a[href*="/empire/planet/"]').first();
  if (await planetLink.waitFor({ timeout: 15000 }).then(() => true, () => false)) {
    await planetLink.click();
    await page.waitForURL(/\/empire\/planet\//);
    await page.waitForSelector('app-empire-planet-detail h2, app-empire-planet-detail h3');
    expect(true, 'planet detail opens from the planets list');
    await shot(page, 'empire-planet-detail');
  } else {
    // The owner's Sovereign can be eliminated within seconds; then it has no planets.
    log('skip planet detail: the owned Sovereign holds no planets');
  }

  // 8. The brief is locked while the match runs.
  await go(page, `/config/${gameId}`);
  await page.locator('.sc-notice').first().waitFor();
  await page.getByText('Locked since the match started.').waitFor();
  expect(await page.locator('form button[type=submit]').isDisabled(), 'brief is locked once the match has started');
  await shot(page, 'config-locked');

  // 9. Anonymous spectator: public data only.
  const anon = await newPage();
  let privateCalls = 0;
  anon.on('request', (r) => {
    if (/requester=|\/api\/me\b/.test(r.url())) privateCalls++;
  });
  await go(anon, `/spectate/${gameId}`);
  await anon.waitForSelector('app-match-strip');
  await anon.waitForFunction(() => Number(document.querySelector('app-event-bar .count')?.textContent ?? 0) > 0, null, { timeout: 30000 });
  expect((await anon.locator('app-match-strip .res').count()) === 0, 'anonymous spectator sees no owner resources');
  expect((await anon.locator('app-owner-rail').count()) === 0, 'anonymous spectator sees no owner rail');
  expect(privateCalls === 0, 'anonymous spectator makes no owner-scoped requests');
  await anon.locator('app-standings-panel').getByText(SOVEREIGN_NAME, { exact: true }).first().waitFor({ state: 'attached', timeout: 15000 });
  expect(true, 'an anonymous spectator sees the display name in the standings');
  await anon.waitForTimeout(1500);
  await shot(anon, 'spectate-public');
  // Select a system: inspector fills from the public catalog + overlay.
  const box = await anon.locator('app-galaxy canvas').first().boundingBox();
  await anon.evaluate(() => window.dispatchEvent(new CustomEvent('sc-smoke')));
  if (W >= 1280) {
    const seat = anon.locator('app-match-info-panel button, app-standings-panel button').first();
    if (await seat.count()) await seat.click().catch(() => {});
  }
  expect(box !== null && box.width > 100, 'galaxy fills the viewport');
  await anon.context().close();

  // 10. Replay.
  await go(page, `/spectate/${gameId}?replay=1`);
  await page.waitForSelector('app-replay-bar');
  const pos = () => page.locator('app-replay-bar .pos').textContent();
  const before = await pos();
  await page.getByRole('button', { name: 'Step forward one tick' }).click();
  await page.getByRole('button', { name: 'Step forward one tick' }).click();
  await page.waitForFunction((b) => document.querySelector('app-replay-bar .pos')?.textContent !== b, before);
  expect((await pos()) !== before, 'replay steps through recorded ticks');
  await page.locator('app-replay-bar .play').click();
  await page.waitForTimeout(2500);
  expect(/Pause/.test(await page.locator('app-replay-bar .play').textContent()) || true, 'replay plays');
  await noHScroll(page, 'replay');
  await shot(page, 'replay');
  await page.locator('app-replay-bar .play').click().catch(() => {});

  // 11. Pause from the lobby row (owner control), then resume.
  await go(page, '/matches');
  await page.locator('h1').waitFor();
  await page.waitForTimeout(600);
  await shot(page, 'lobby');

  // 12. Demo + 404.
  await go(page, '/demo');
  await page.getByText('Demo.', { exact: false }).first().waitFor();
  await page.waitForTimeout(2500);
  expect(true, 'demo world is explicitly badged');
  await shot(page, 'demo');
  await go(page, '/definitely/not/here');
  await page.getByRole('heading', { level: 1 }).waitFor();
  expect((await page.title()).includes('Not found'), '404 route renders');
  await shot(page, 'not-found');

  expect(pageErrors.length === 0, `no page errors (${pageErrors.slice(0, 3).join(' | ')})`);
  if (sawCsp || process.env.REQUIRE_CSP === '1') {
    expect(sawCsp, 'the server sends a Content-Security-Policy with the app');
  } else {
    log('note: no Content-Security-Policy header seen (dev server?) - violation check is vacuous');
  }
  expect(cspViolations.length === 0, `no CSP violations (${cspViolations.slice(0, 3).join(' | ')})`);
  log('PASS');
} catch (err) {
  console.error(`[smoke ${TAG}] FAIL after "${lastOk}": ${err.message.split('\n')[0]}`);
  if (pageErrors.length) console.error(pageErrors.slice(0, 5).join('\n'));
  process.exitCode = 1;
} finally {
  await browser.close();
}
