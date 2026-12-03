# frontend/ — Angular 21 app (Stellar Compact)

> Before adding code, read `.claude/skills/angular21-signals`, `galaxy-rendering`, `lod-tiling`,
> `realtime-websocket`, and the specs in `docs/specs/`. Port the camera model from `poc/galaxy-navigator.html`.
>
> **UI redesign:** `frontend/DESIGN.md` is the authoritative design system (tokens, type, components)
> for any HUD/UI redesign work — follow its tokens and the black-and-white-only rule.

Angular 21 standalone + signals + zoneless change detection. No NgModules, no Zone.js.

Generated using [Angular CLI](https://github.com/angular/angular-cli) version 21.2.13.

## Screens

| Route | What it is | Data |
|---|---|---|
| `/` → `/matches` | Lobby: every match with status, tick, seats, profile; create / start / pause / resume; claim a seat | `GET /api/games` (polled), `GET /api/system/llm` |
| `/spectate` | Reopens the last match you watched, else the first live one | — |
| `/spectate/:gameId` | Live HUD: galaxy + territory, standings, event ticker + log, minimap, system inspector. Signed-in seat owners also get their empire rail and resource bar | STOMP `/topic/game/{id}/…` + public REST; owners add the `/user` queue and `GET /state?requester=` |
| `/spectate/:gameId?replay=1` | Replay: scrub bar with milestone markers, play / pause / step, speed | `GET /replay`, `/replay/{tick}`, `/events` |
| `/me` | The seats you own | `GET /api/me/games` |
| `/config`, `/config/:gameId` | Brief your Sovereign (persona, goals, hard constraints, model tier); saving a first brief claims a seat | `POST /api/games/{id}/factions`, `GET /api/factions/{id}` |
| `/empire/*` | Your empire in one match: overview, planets, planet detail, fleets, diplomacy, wars, technology | live owner WorldView only |
| `/demo` | Scripted showcase world that runs in the browser. Always badged DEMO; never mixed with live data | none (no server) |
| `/login` | Development sign-in (username only) | `POST /api/auth/login` |

All routes are lazy-loaded and set a document title. Unknown URLs render a 404 page.

### Where things live

- `src/styles.css` — the design system: tokens and global primitives (see `DESIGN.md`, last section).
- `src/app/app.ts` — app shell (top bar, navigation, connection status, user menu).
- `src/app/stores/match-session.store.ts` — the one place that opens a match: resolves your seat, connects STOMP, polls the roster, loads replay data. Pages only call `open()` / `close()`.
- `src/app/stores/owner-view.store.ts` — the owner's private WorldView, plus per-tick resource deltas derived from consecutive views.
- `src/app/features/hud/` — HUD shell (responsive layout) and its panels.
- `src/app/util/` — formatters (`format.ts`), deterministic display names for systems (`system-names.ts`), status chips.

### Known gaps (the server does not expose these yet)

- **Sovereign decision log** — the WorldView carries no record of what the agent decided or why, so the owner HUD cannot show it.
- **Victory thresholds** — not in any public endpoint; standings show score and each Sovereign's share of claimed systems instead of progress to a threshold.
- **Seat choice** — the server assigns the seat when you save a brief (a free LLM seat first, else any free seat); the UI predicts which, it cannot choose.
- **Names** — factions are shown as the server names them (`Sovereign-N`); systems have no server-side name, so the client derives a stable readable one from the id.
- **Replay map** — replay frames carry events and standings but no map state; territory is reconstructed from the public event log, and fleets / blockades are not shown in replay.
- **Buildings and the tech tree** — the WorldView lists slots and known technology ids, not building lists or the tree.
- **Who may control a match** — the start / pause / resume buttons are shown to seat owners and to the browser that created the match; the server remains the authority and may still refuse.

## Development server

To start a local development server, run:

```bash
npm start
```

This serves the app on `http://localhost:4200/` and proxies `/api` and `/ws` to the game server on `:8080` (start that first — see `backend/`). The application will automatically reload whenever you modify any of the source files.

## Code scaffolding

Angular CLI includes powerful code scaffolding tools. To generate a new component, run:

```bash
ng generate component component-name
```

For a complete list of available schematics (such as `components`, `directives`, or `pipes`), run:

```bash
ng generate --help
```

## Building

To build the project run:

```bash
ng build
```

This will compile your project and store the build artifacts in the `dist/` directory. By default, the production build optimizes your application for performance and speed.

## Running unit tests

To execute unit tests with the [Vitest](https://vitest.dev/) test runner, use the following command:

```bash
ng test
```

## Quality gates

```bash
npm run lint
npx ng test --watch=false
npm run build        # budgets: initial 500 kB warn / 1 MB error; component style 6 kB warn / 10 kB error
```

## End-to-end smoke test

`e2e/smoke.mjs` drives a real browser against a **live** server with dev login enabled
(lobby → sign in → create match → brief a Sovereign → start → spectate as owner → empire pages →
anonymous spectator → replay → demo → 404). It needs Playwright, which is not a project dependency:

```bash
npm run build                                   # the server serves dist/
NODE_PATH=$(npm root -g) node e2e/smoke.mjs     # 1440x900 against http://localhost:8080
VIEWPORT=390x844 SHOTS=/tmp/shots NODE_PATH=$(npm root -g) node e2e/smoke.mjs
BASE_URL=http://localhost:4200 NODE_PATH=$(npm root -g) node e2e/smoke.mjs
```

`e2e/heap.mjs` watches one live match as its owner for five minutes and fails if the JS heap keeps growing.

## Additional Resources

For more information on using the Angular CLI, including detailed command references, visit the [Angular CLI Overview and Command Reference](https://angular.dev/tools/cli) page.
