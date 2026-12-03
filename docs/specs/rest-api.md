# Spec — REST API (config, CRUD, tiles)

Described contract only; no implementation. All under `/api`. JSON unless noted. A **dev
authentication** flow (username-only JWT) is now implemented — see *Authentication (dev)* below;
it replaces the `X-Owner-Token` stand-in as the preferred way to establish a `Principal`, and is
designed to be swapped for Google OAuth later by changing only the token issuer/decoder.

## Galaxy tiles (the scale-critical endpoint)

```
GET|HEAD /api/galaxy/{gameSeed}/tile/{level}/{x}/{y}[?shape=small|medium|large|colossal]
    → 200 TilePayload | 304 Not Modified | 400 problem+json
    TilePayload =
      | AggregateTile { kind:"aggregate", shape, level, x, y, bbox{minX,minY,maxX,maxY}, impostors[ {x,y,weight} ], stars[ Star ], colorStats {avgDensity,peakDensity,sampleCount,estimatedStars}, schemaVersion }   // coarse zoom
      | StarListTile  { kind:"starlist", shape, level, x, y, bbox{minX,minY,maxX,maxY}, stars[ Star ], schemaVersion }  // fine zoom
    Star = { localId, x, y, spectral, brightness, size }
    Cache: immutable scenery → long TTL + CDN; ETag by (seed,shape,level,x,y,schemaVersion)
```

**Galaxy shape (`?shape=`).** A tile belongs to a galaxy *shape* — the size class of the galaxy
(`docs/specs/procedural-catalog-algorithm.md` §9). The shape is selected by the optional `shape`
query parameter:

| `shape` | `r_max` | expected stars | first star-list level | notes |
|---|---|---|---|---|
| *(absent)* / `small` | 1 000 | ~6.8e2 | 3 | the original galaxy; URL, body bytes aside from the new fields, and ETag derivation unchanged |
| `medium` | 16 000 | ~1.75e5 | 7 | |
| `large` | 128 000 | ~1.12e7 | 10 | |
| `colossal` | 2 048 000 | ~2.87e9 | 14 | the billion-star class |

- The value must be one of the four **exact lower-case** names; anything else ⇒ `400`. Clients
  SHOULD omit the parameter for `small` (one URL per tile; `?shape=small` is accepted and returns
  the same body and ETag, but is a second CDN object).
- The shape is part of the resource identity: it is in the body (`shape`), in the **ETag** (for
  `small` the tag is the historical `(seed, level, x, y, schemaVersion)` mix; every other shape
  mixes in a shape-domain word, so the same address in two shapes never shares a validator), and in
  the server cache key. CDNs MUST key on the query string.
- `MAX_LEVEL = 20` for every shape. The level split is **derived from the shape**
  (`starListMinLevel`, exposed on `GameSummary.galaxy`): a level is a star list only when the
  expected star count of its densest tile fits the per-tile budget (512); every coarser level is an
  aggregate. Every star-list tile therefore covers at most 5×5 placement cells in every shape.

**Tile schema version 3** (`schemaVersion: 3`). Additions relative to version 2 (below):
- `shape` on both tile kinds.
- **`AggregateTile.stars`** — *representative stars*: real catalog stars (same `Star` shape and the
  same `localId`s the star lists below carry), sampled from a nested lattice of at most 16×16
  placement cells of the footprint, brightest first (ties by unsigned id), at most 128. Because the
  lattice is nested, a star shown at one aggregate level is still shown at every finer level and in
  the star list that finally contains it — zooming only ever *adds* stars (no popping). The list
  is seed-dependent, so aggregate tiles are no longer seed-independent.
- **`colorStats.estimatedStars`** — the expected number of stars in the footprint (a double;
  density integral estimate, seed-independent). Informational (HUD / diagnostics).
- Generation cost is bounded for every tile of every shape: an aggregate evaluates 64 density
  samples and at most 256 placement cells; a star list at most 25 cells.

Path parameters are **canonical decimal integers** (no `+`, no leading zeros, no `-0`), so each
tile has exactly one URL — one cache key, one CDN object. `gameSeed` is a signed 64-bit integer;
it is a path segment (text), so the whole range is exact. Clients MUST carry it as a string end to
end: a JavaScript number is only exact up to 2^53.

**Tile schema version 2** (the retired Java service emitted version 1). Two deliberate contract
fixes relative to version 1, still in force in version 3:
- **`localId` is a string.** It is the star's stable 64-bit seed-derived id rendered as its
  **unsigned decimal string** (e.g. `"17293822569102704640"`) — the same form the TypeScript client
  generator uses for `CatalogStar.id`. Version 1 sent a signed JSON number, which browsers silently
  round above 2^53, so nearly every id arrived corrupted. Never parse it to a number. Stars are
  ordered by this id as an unsigned integer.
- **`activeSystemId` is removed.** A tile body is cached as `immutable` for a year and its ETag is a
  function of `(seed, level, x, y, schemaVersion)` only, so it must be a pure function of exactly
  those inputs. Which stars are live systems changes during a match; a pointer baked into the body
  would be stale in every browser and CDN the moment a star is promoted. The join is therefore done
  **client-side through the overlay layer**: the overlay (`no-store`, keyed by `systemId`, below)
  identifies the star of each active system by `starId` = the tile `localId`, and the client
  attaches overlay state to the tile star with that id. Server-side, the `ActiveSystemIndex` seam
  (`starId → systemId`, supplied by the match service) serves those dynamic readers; it is never an
  input of a tile.

Number shapes: `level`, `x`, `y`, `sampleCount`, `schemaVersion` are integers; coordinates, `bbox`
edges, `weight`, densities, `brightness`, `size` are JSON doubles; `spectral` is one of
`O B A F G K M`.

Tile addressing & LOD split (full quadtree/Hilbert):
- A quadtree over the galaxy square `[-R_MAX, R_MAX]²` (galaxy units). Level `L` has `2^L`
  tiles per axis; tile `(x,y)` covers `[ -R_MAX + x·side , -R_MAX + (x+1)·side ]` on each axis
  where `side = 2·R_MAX / 2^L`. `x,y ∈ [0, 2^L)`. `MAX_LEVEL = 20` (full deep-zoom descent: at
  level 20 a tile spans `2000/2^20 ≈ 0.0019` units, far below `CELL_SIZE = 50`, i.e. individual-
  star scale). The pure addressing/curve math lives in the framework-free galaxy crate
  (`stellar_galaxy::tile`); the server's `tiles` module is a thin adapter.
- Levels `0..(STAR_LIST_MIN_LEVEL-1)` (`STAR_LIST_MIN_LEVEL = 3`) return an **AggregateTile**:
  the density field sampled on an 8×8 grid over the region (`colorStats`), with the non-zero
  samples as `impostors`, brightest first, at most 64 — the galaxy glow/arms, NOT individual
  stars. It does not depend on the seed (the field is the galaxy's fixed shape).
- Levels `>= STAR_LIST_MIN_LEVEL` return a **StarListTile**: the procedural stars whose positions
  fall inside the tile bbox (min-inclusive, max-exclusive), generated by the shared catalog
  (`stellar_galaxy::catalog::tile_stars`), so server tiles are identical to client-side scenery;
  each star's spectral/brightness/size come from the same seed-derived system.
- A non-canonical or non-numeric segment, a `level` outside `0..=MAX_LEVEL`, or `x/y` outside the
  level's grid → `400 Bad Request` (`application/problem+json`). Nothing is generated.

Hilbert ordering & generate-on-miss cache:
- Tiles are ordered by a **Hilbert curve** per level: `hilbertIndex(level, x, y)` is a per-level
  bijection onto `[0, 4^L)` whose consecutive indices are spatial 4-neighbours, so a viewport (a
  contiguous 2-D rectangle) maps to a few short contiguous index runs — good cache/CDN/range
  locality.
- The server uses a bounded **generate-on-miss** cache (`TileCache`) keyed by
  `(gameSeed, level, hilbertIndex(level,x,y))`, capacity `tiles.cache_capacity` (default 4096)
  entries, CLOCK (second-chance, LRU-approximating) eviction. An entry is the **encoded** tile: the
  serialised JSON plus its gzip and Brotli forms, so a hit serialises and compresses nothing.
  Concurrent misses for one tile share a single generation (single flight), which runs off the
  async reactor. The cache is a pure optimisation (memory `O(capacity)`, never `O(catalog)`); every
  tile stays reproducible from the seed, so the cache is never the source of truth and a cache hit
  is byte-identical to a cold generation.

Caching / conditional-GET contract (MUST):
- `Cache-Control: public, max-age=31536000, immutable` and `Vary: Accept-Encoding` on every `200`
  and `304`.
- `Content-Type: application/json`. The body is served pre-compressed in the coding negotiated from
  `Accept-Encoding` — `br` or `gzip` (highest q-value, ties to `br`), else uncompressed — with the
  matching `Content-Encoding`.
- A strong validator computed from `(gameSeed, level, x, y, schemaVersion)` only — independent of
  the generated content but stable because the content is a pure function of those same inputs.
  A strong validator must differ between content codings (RFC 9110 §8.8.1), so the three
  representations are tagged `ETag: "<hex>"` (identity), `"<hex>-gzip"`, `"<hex>-br"`, with the
  same `<hex>` (lower-case, no leading zeros; the same mix as the Java `TileEtag`). Same request ⇒
  identical ETag on every call and process.
- `If-None-Match` is evaluated with weak comparison and matches when it lists **any** coding's tag
  of this tile, or `*` (comma-separated lists, repeated header lines and `W/` prefixes are handled)
  → `304 Not Modified` with the ETag (of the negotiated coding), `Cache-Control` and `Vary`, and no
  body. A `304` is answered from the address alone: the tile is neither generated nor looked up.
- Tiles are never persisted; the cache is a pure-CDN/client optimisation (lod-tiling invariant).
- **Bounded generation.** At most `tiles.max_pending_generations` (default 256) uncached tiles may
  be queued or generating at once. A miss beyond that is refused with **`503`** `problem+json` and
  `Retry-After: <tiles.busy_retry_after, seconds>` instead of queueing without bound; cached tiles,
  `304`s and requests that join a generation already in flight are never refused. A queued
  generation whose every requester has gone away is abandoned before it starts.

Pre-bake / CDN warming (populate the common views' cache):
```
POST /api/galaxy/{gameSeed}/prebake?level=L&minX&minY&maxX&maxY     (operator only)
    → 200 { coarseTiles, activeTiles, totalTiles }   (Cache-Control: no-store)
    | 400 problem+json | 401 problem+json | 403 problem+json | 503 + Retry-After
```
- **Requires an operator**: an authenticated principal listed in `auth.admin_principals` (`401`
  without a principal, `403` for any other user — with no operator configured nobody may call it).
  It is an operations endpoint that spends CPU and cache capacity on demand. (The Java service left
  it open; the first Rust server let any logged-in user call it.)
- The warm runs in small waves under the tile cache's pending-generation bound (below); if the
  tile service is saturated it answers `503` + `Retry-After` like a tile read.
- Warms (a) every coarse aggregate level `0..(STAR_LIST_MIN_LEVEL-1)` (fixed, tiny set: 21 tiles)
  and (b) the fine star-list tiles overlapping the active-region world bbox at `level`, row-major
  from the bbox's minimum corner, hard-capped by `MAX_ACTIVE_TILES` (1024) so the warm never
  iterates the catalog. Bbox corners may be given in either order and are clamped to the galaxy.
- `level` MUST be a served star-list level (`STAR_LIST_MIN_LEVEL..=MAX_LEVEL`) and all four bounds
  finite numbers, else `400`. All five query parameters are required.
- The counts are tiles requested from the cache (already-warm tiles included), so the call is
  idempotent. Warming is a `TileCache` get against the same cache the GET handler reads, so it only
  triggers the same deterministic generation a live request would (no galaxy mutation). After a
  warm, the matching `GET .../tile/...` (and the CDN in front) are cache hits and still carry the
  identical `immutable` + ETag headers — the pre-bake does not alter tile responses or break caching.

Active-state overlay (separate, thin, dynamic — NOT baked into star tiles):
```
GET /api/galaxy/{gameId}/overlay?bbox=minX,minY,maxX,maxY&sinceTick=N
    → 200 { gameId, asOfTick, sinceTick, bbox{minX,minY,maxX,maxY},
            systems[ {systemId, starId, x, y, owner, tint, contested, blockaded,
                      fleets[], routes[ {toSystemId} ] } ],
            blockades[ {systemId} ] }
    | 400 problem+json (bbox missing / malformed / non-finite) | 404 (unknown game)
```
- `{gameId}` is the match id (a UUID); anything else is `404`. `Cache-Control: no-store`.
- `bbox` is required, in galaxy units, as `bbox=minX,minY,maxX,maxY` **or** as four separate
  `minX`/`minY`/`maxX`/`maxY` parameters. Corners may come in either order (they are normalised);
  a missing, short, non-numeric or non-finite bbox is `400`. The response contains only active
  state whose system position falls inside the bbox (edges inclusive) and echoes the normalised
  `bbox` as an object.
- `asOfTick` is the overlay **revision**: the number of ticks committed so far (`0` for a match
  that has not resolved a tick). It is the cursor a client stores.
- `sinceTick` (optional, default `0`): `0` (or negative) ⇒ a **full snapshot** of every active
  system in the bbox; `N > 0` ⇒ only systems whose public overlay record changed at a revision
  `> N` — a thin diff. A system that **reverted** (lost its owner, its last fleet left) is part of
  the diff with its now-empty record, so a client applying diffs always converges on the full
  snapshot. After the match was reloaded from the store (restart, idle eviction) the change history
  restarts conservatively: a diff may then contain unchanged systems, never fewer.
- **Tile join.** Star tiles carry no active-system pointer (see *Galaxy tiles*). Each `systems[]`
  entry identifies its star by `starId` — the unsigned decimal **string** equal to the tile star's
  `localId` — and carries the star's world position `x`,`y`. The client joins overlay state onto
  tile stars by `starId` (never by parsing it to a number).
- Per system: `systemId` (`sys-<starId>`), `owner` (faction id or `null`), `tint` (the owner's
  display colour `#RRGGBB`, `null` when unowned), `contested` (fleets at war with the owner or with
  each other are present), `blockaded`, `fleets[]` (the ids of the factions with a fleet there —
  presence only, never strength), `routes[]` (the far ends of this system's active trade routes).
  `blockades[]` lists the blockaded systems of the bbox (the same fact as `blockaded`, kept for
  clients of the first contract). Everything here is public common knowledge.
- The overlay carries NO star/scenery data and is never routed over the websocket: the live topic
  `/topic/games/{gameId}/overlay` only announces `{ asOfTick, changedSystems[] }` and the client
  fetches this resource. Heavy star tiles MUST NOT be designed to flow over WS.

## Match lifecycle

```
POST /api/games                      { seed?, size?, galaxyShape?, factionCount?, tickIntervalMs?, victoryCondition?, balanceProfile?, seats?, joinPolicy? } → 201 GameSummary { gameId, gameSeed, status:CREATED, tick, isCreator, canControl, balanceProfile, factions[], size, galaxyShape, galaxy { shape, rMax, starListMinLevel, maxLevel, expectedStars }, joinPolicy, spectatorDelayTicks } + { joinCode? }
GET  /api/games/{gameId}/access      → MatchAccess { gameId, joinPolicy, joinable, directivesLocked, isCreator, canControl, joinCode? }
GET  /api/games[?status=&limit=]     → GameSummary[]  (newest first)
GET  /api/games/{gameId}             → GameSummary
POST /api/games/{gameId}/start       → GameSummary status:RUNNING
POST /api/games/{gameId}/pause       → GameSummary status:PAUSED
POST /api/games/{gameId}/resume      → GameSummary status:RUNNING
GET  /api/games/{gameId}/state[?requester=factionId] → SpectatorView | (owner only) WorldView
GET  /api/games/{gameId}/events?fromTick=&limit= → EventsPage { gameId, fromTick, events[ {tick, seq, type, parties[], systemId, techId?} ], nextFromTick }
GET  /api/games/{gameId}/leaderboard → LeaderboardResponse { gameId, tick, entries[ {rank, factionId, score} ] }
GET  /api/games/{gameId}/factions    → FactionRow[] { factionId, name, tint, seatType, status, score, rank, systems, configured }
GET  /api/system/llm                 → { provider, reachable, defaultTier }   (informational)
```

Implemented contract (Rust server, `crates/server/src/matches`). Every response is
`Cache-Control: no-store`; errors are RFC 9457 `application/problem+json`.

- **Identity and authorisation of writes.** `gameId` is a UUID. With `auth.require_login_for_writes`
  (default **true**) `POST /api/games` requires an authenticated principal (`401` otherwise) and
  records it as the match creator. `start` / `pause` / `resume` are restricted to **the creator**
  of that match, or an **operator** (a principal listed in `auth.admin_principals`): no principal ⇒
  `401`, anyone else ⇒ `403`. 🔒 **Owning a seat grants no lifecycle control** (the first Rust
  server let any seat owner start, pause and resume; with open seat claiming that handed every
  match to every logged-in user). With `auth.require_login_for_writes=false` (development), a match
  created anonymously has no creator and may be driven by anyone; a match created by a principal
  stays restricted. The demo match has no creator and is driven only by the server or an operator.
  Reads are public.
- **Join policy** (🔒 who may take a seat). `joinPolicy` is fixed at creation and returned in every
  `GameSummary`:
  - `invite` (**default**) — only the creator may take a seat, plus anyone who presents the
    match's **join code** in the attach request. The code is generated by the server (80 random
    bits, 16 characters of `[A-Z2-7]`), returned **once in the `201` body** (`joinCode`, to whoever
    created the match) and afterwards only to the creator or an operator through
    `GET …/access`. It never appears in a `GameSummary`, a list, an event or a log line.
  - `open` — any authenticated principal may take a free seat (no code).
  An unknown value is `400`. Matches stored before join policies existed are `invite` without a
  code: only their creator can take a seat.
- **Access** (`GET /api/games/{gameId}/access`) tells the caller what it may do, so a client can
  hide what would be refused: `joinPolicy`; `joinable` (a first-time attach is still possible: the
  match has not started); `directivesLocked` (Sovereign configuration is frozen, see *Sovereign
  configuration*); `isCreator`; `canControl` (the caller may `start`/`pause`/`resume`);
  `joinCode` — present only for the creator or an operator of an `invite` match. Anonymous callers
  get the public fields with `isCreator:false` (and `canControl:false` unless the match is open to
  everyone as described above). It is advisory: every write re-checks server-side.
  Every `GameSummary` (`GET /api/games`, `GET /api/games/{gameId}`, the lifecycle responses and
  the `201` of a create) carries the same two flags **for the authenticated caller**:
  `isCreator` and `canControl`, computed server-side from the verified principal (both `false`
  for an anonymous caller, unless the match is open to everyone as above). A list can therefore
  show Start/Pause/Resume to the creator on any device without one `…/access` call per row. The
  creator's name is never part of a `GameSummary`; `/api` responses are `no-store`.
- **Quotas per creator** (`429` `problem+json`, nothing changes). A principal may have at most
  `matches.max_unfinished_per_principal` (16) matches that are not `CONCLUDED`/`ARCHIVED`, at most
  `matches.max_llm_seats_per_principal` (16) `LLM` seats across them, and at most
  `matches.max_running_per_principal` (4) of them `RUNNING` (checked on `start`/`resume`).
  Operators and the server's own matches are exempt. These sit under the global caps
  (`matches.max_running`, `matches.max_games`), so one account cannot take the whole server.
- **Fair model scheduling.** Model calls are bounded globally (`agent.max_concurrency`) and per
  match (`agent.max_concurrency_per_match`, default 2): a match with many `LLM` seats queues behind
  itself, never in front of other matches. A seat that does not get a model slot before the phase
  deadline Holds for that tick, as with any slow provider.
- **Idle matches expire.** A match that is not ticking and has not changed for
  `matches.idle_archive_after` (default 7 days; `0s` disables) is retired by the server: a
  `CREATED`/`LOBBY` match (never started — nothing to replay) is **deleted**; a `PAUSED` match is
  concluded and archived (`PAUSED→CONCLUDED→ARCHIVED`), keeping its replay.
- **Create** (`POST /api/games`) seeds a small galaxy deterministically in
  `(seed, factionCount, balanceProfile, size)` and returns `201` with the `GameSummary`. The body
  is optional (absent/empty ⇒ all defaults) and limited to 16 KiB (`413` beyond). Fields: `seed`
  (an **integer** within ±(2^53 − 1) so it survives JSON; out of range, fractional or non-numeric ⇒
  `400`; omitted ⇒ drawn from the operating system's random source at the API edge, never
  wall-clock), `factionCount` (default 2, **clamped** to `[2,8]`), `balanceProfile` (default
  `small-default`; unknown ⇒ `404`), `size` (`SMALL`|`MEDIUM`|`LARGE`, default by profile; unknown ⇒
  `400`; how much neutral space the match starts with — the neutral systems dealt per faction at
  each size are the profile's `bootstrap.neutralsPerFaction`, `docs/specs/balance-config.md`), `tickIntervalMs` (wall-clock cadence of this match, clamped to
  `matches.min_tick_interval..max_tick_interval`, default `tick.interval`; orchestration timing,
  never an engine input), `victoryCondition` (informational: victory rules live in the balance
  profile, rule 6). The match starts in `CREATED`, `tick` 0.
- **Galaxy shape.** `galaxyShape` (`small`|`medium`|`large`|`colossal`, case-insensitive, default
  `small`; unknown ⇒ `400`) selects the size class of the galaxy the match is played in. It is
  independent of `size` (the match-size / balance tier) and is stored with the match. Every
  `GameSummary` carries it back: `galaxyShape` (the name) and `galaxy { shape, rMax,
  starListMinLevel, maxLevel, expectedStars }` — the geometry a client needs to address tiles
  (`?shape=`), size its camera range (`zMax = 15 + log2(rMax / 1000)`) and pick LOD levels, without
  hard-coding the table. The playable (active) region is seeded **without iterating the catalog**:
  for `small` it is the historical neighbourhood of the origin (bootstrap bit-identical); for
  larger shapes it is a bounded neighbourhood (at most 13×13 placement cells) around a
  seed-chosen anchor — the densest of 24 seed-hashed points within `0.6·rMax`.
  Creation is rate-limited per principal (per **resolved client address** when anonymous — see
  *Client address*; never a header the client controls): `matches.create_per_minute`, `429`
  beyond. The limiter's key table is bounded and recycles its least recently seen keys, so
  filling it cannot lock out other callers.
- **Per-seat agent selection** (🔒 security-sensitive): the optional `seats` field is a per-seat
  list of tokens from the **closed whitelist** `SCRIPTED` | `AGGRESSIVE` | `LLM` (case-insensitive),
  in faction-id order (`faction-1`, `faction-2`, …).
  - **Whitelist only.** An unknown/blank token ⇒ `400`
    `unknown seat type: X (allowed: [SCRIPTED, AGGRESSIVE, LLM])`. Tokens select an enum variant;
    nothing is ever instantiated from request input.
  - **Length.** When present, `seats.length` must equal the **clamped** `factionCount`, else `400`
    `seats length (n) must equal the (clamped) factionCount (m)`. `[]` means "unspecified".
  - **Default.** Omitted/empty ⇒ every seat is `SCRIPTED`.
  - **`LLM` seats are available.** An `LLM` seat is played by a model through the provider-neutral
    agent runtime (`agent.*` settings: provider, base URL, per-tier model names; Ollama by default —
    never request input). Its persona, goals, hard constraints and model tier are the Sovereign
    configuration attached to the seat (below); an `LLM` seat without one plays the default persona
    at `agent.default_tier`. The model's answer is validated against the closed action schema;
    invalid ⇒ one re-prompt with the reason ⇒ Hold. A provider that is slow, down or unreachable
    never stalls the match: at the phase deadline the seat Holds for that tick.
    `GET /api/system/llm` reports whether the configured provider endpoint accepts connections; it
    is informational and independent of `/readyz`.
- **List** (`GET /api/games`) returns summaries newest first. `status` filters by lifecycle status
  (case-insensitive; unknown ⇒ `400`); `limit` is clamped to `1..=200` (default 50).
- **`tick` in a summary** is the number of ticks resolved so far (the tick the match will resolve
  next); once `CONCLUDED` it stays at the concluding tick.
- **Lifecycle transitions** follow the engine state machine
  (`CREATED→LOBBY→RUNNING→(PAUSED↔RUNNING)→CONCLUDED→ARCHIVED`). `start` drives
  `CREATED→LOBBY→RUNNING` and starts the tick loop; `pause` stops it after the tick in flight
  (`RUNNING→PAUSED`); `resume` restarts it from the stored state (`PAUSED→RUNNING`). An **illegal
  transition is `409 Conflict`**. The match concludes itself (`RUNNING→CONCLUDED`) when a victory
  condition fires. At most `matches.max_running` matches tick at once: a `start`/`resume` beyond it
  is `429` and changes nothing.
- **Durability.** Every tick is committed in one transaction (validated actions, messages, events,
  state snapshot, status, bot memory) **before** anything of it is published or readable. A tick
  that cannot be committed is discarded: the match is marked `PAUSED` and can be resumed once the
  store is back. With `database.url` set, `RUNNING` matches are resumed at boot and continue
  exactly as an uninterrupted run would (same per-tick state hashes); without it matches live in a
  bounded in-memory store and are lost on restart.
- **State read** (`GET …/state`). Without `requester`: the strictly public `SpectatorView`
  `{ gameId, tick, status, reputations[ {factionId, reputation} ], factions[ {factionId, name, tint} ], victory }`
  — no private faction state at all. `victory` is how the match is won and who is on course to
  win it: `{ condition, enabled, thresholds{}, holdTicks, hardTickLimit, holds[], alternate? }`.
  `condition` is the profile's **primary** condition (`DOMINATION` | `ECONOMIC` | `DIPLOMATIC` |
  `SURVIVAL` | `WONDER` | `ASCENSION`) and `enabled` whether the conditions are evaluated;
  `thresholds` carries that condition's own balance values by config key (`systemPct`;
  `influenceTarget`, `orTopForTicks`, `orTopMinShare`; `allianceMajorityPct`; `tickLimit`;
  `stages`; `ascensionRequiredTier`); `holdTicks` is how long the primary condition must be kept
  (0: it wins when met); `hardTickLimit` the tick at which the top-scored survivor wins regardless
  (0: none). `alternate` — present only when the profile names a second condition that also wins
  (`victory.alternate`, game-design 07 §1) — is `{ condition, thresholds{}, holdTicks }` with the
  same meaning for that condition (for `ECONOMIC`: the Influence target, and the lead of
  `orTopMinShare` of the target kept for `orTopForTicks`).
  `holds[]` lists the running hold timers
  `{ kind, condition, holders[], sinceTick, heldTicks, requiredTicks }` — `kind` is `CONDITION`
  (the primary condition), `ALTERNATE` (the alternate condition) or `INFLUENCE_TOP` (the Influence
  lead of an `ECONOMIC` condition, primary or alternate; its single holder is who currently
  leads); `condition` names the condition the hold is about; `requiredTicks` is **that hold's
  own** requirement (the primary's `holdTicks`, the alternate's `holdTicks`, or `orTopForTicks`)
  and `heldTicks` counts `0..=requiredTicks`. Every hold was announced by a `VictoryImminent`
  event on the tick it started. A record the profile gives no meaning to is not listed; the list
  is empty when nobody is on course. All of it is balance configuration or already-public knowledge. With `?requester=factionId`: that faction's fog-filtered
  `WorldView`, built by the authoritative `WorldViewBuilder` with the match's balance profile (so
  it carries the `rules` price list and every field of `agent-io-schema.md`), **only for the
  verified owner of that seat**: no authenticated principal ⇒ `401`; a principal that does not own the seat (including a
  seat nobody owns) ⇒ `403`; a `requester` that is not a seat of the match ⇒ `404`.
  🔒 The Java service returned any faction's private view to whoever named it in the query string;
  that hole is closed.
- **Events** (`GET …/events`) page the append-only public event log: `fromTick` is an inclusive
  lower bound (negative ⇒ 0), events are ordered by `(tick, seq)` and each carries its `seq` (its
  position within its tick). `limit` is **clamped** to `1..=1000` (default 200), never rejected.
  A page ends on a tick boundary (a tick is never split; a single tick larger than the limit is
  returned whole). `nextFromTick` is the forward cursor, or `-1` at the end of the log. `systemId`
  is always present (`null` when the event has no system); `techId` only on `TechUnlocked`.
- **Leaderboard** (`GET …/leaderboard`) is the engine's config-weighted ranking at the last
  resolved state: `entries[]` rank-1-first (score desc, faction id asc on ties). It is public —
  and it is **not** free of hidden information: see *What spectators can see* below.
- **What spectators can see (the information model).** 🔒 Public spectator data is
  *omniscient-ish by design*: this is a game people watch. The score is an exact weighted mix of
  each faction's stockpiles, technology and military strength (weights in the balance profile), so
  a spectator who follows it tick by tick can infer movements in those hidden quantities; the
  overlay publishes ownership, fleets, trade routes and contested systems galaxy-wide; the event
  log is the public record. None of that is a leak, because of two rules that *are* enforced:
  1. **An agent only ever receives its fogged `WorldView`.** No spectator payload, leaderboard,
     overlay or event feed is an input to any Sovereign's prompt or to a scripted bot; the only
     path from the server to an agent is the fog-filtered view built by the `WorldViewBuilder`.
  2. **A Sovereign's directives are frozen from the first `start` until the match is
     `CONCLUDED`** (*Sovereign configuration*). A human who watches the omniscient stream cannot
     pause, feed what they saw into persona/goals/constraints, and resume: the only channel from a
     spectator to an agent is closed for as long as the match can still be played.
  A third, optional rule is the **spectator delay** (next item).
- 🔒 **Spectator delay** (`spectator.delay_ticks`, server config, default `0` = live, at most
  1024). With `N > 0`, **everything public about an unfinished match is the match as it was N
  resolved ticks ago**, so nothing a spectator can read helps anyone play the current tick:
  - *What is delayed* — every surface that is not an owner-only view: `GameSummary.tick` (also in
    `GET /api/games` and `GET /api/me/games`), `GET …/state` without `requester` (the victory block
    included), `…/leaderboard`, `…/factions` (status, score, rank, systems), the galaxy overlay
    and the active-star set behind tiles, `…/events` (events of ticks that are not public yet are
    not served, and `nextFromTick` is `-1` at the public head), the replay manifest and frames
    (`lastTick` is the public head; a seek past it clamps to it), and the public STOMP topics
    (`websocket-protocol.md`). With `C` ticks committed, the public "current tick" is
    `firstTick + max(0, C − N)`; until `C > N` spectators see the opening position.
  - *What is live* — only what a seat owner may see of **their own** seat: the fogged `WorldView`
    of `GET …/state?requester=` and of their private STOMP queue. A seat owner who reads a public
    surface gets the delayed view like anyone else.
  - *Lifecycle* — the delay holds for as long as the match can still be played: `CREATED`,
    `RUNNING` and **`PAUSED`** (a pause does not flush it; the lifecycle status itself is not
    delayed). When the match is **`CONCLUDED`** the delay is flushed: the held-back ticks are
    published in order on the live topics, then the final state, and every surface above serves the
    end of the match. `ARCHIVED` matches are likewise not delayed.
  - *Reporting* — `GameSummary.spectatorDelayTicks` is `N` while the match is unfinished and `0`
    when the server runs live or the match is over; clients show a "Delayed N ticks" hint from it.
  - *Restarts* — nothing about the delay is persisted. When a match is loaded from the store
    (boot, resume, or a lazy load of an idle match) the server rebuilds the delayed view by
    re-resolving the stored action log from the newest keyframe at or before the delayed head,
    verifying every recorded state hash, and queues the ticks after it; it never serves the stored
    head in the meantime, and a log that does not reproduce fails the load (`500`) instead of
    falling back to live data. Both stores (memory, PostgreSQL) behave the same.
  - *Not covered* — operator-only telemetry (`/metrics`, logs) is not a public surface. Changing
    `spectator.delay_ticks` applies from the next process start, to every unfinished match.
- **Factions** (`GET …/factions`) lists the seats in faction-id order: `factionId` (the seat id,
  e.g. `faction-1`), `name` (the seat's display name, else its default `Sovereign-N` — *Sovereign
  display names*; untrusted text, render as text only), `tint` (`#RRGGBB`, stable per seat), `seatType`
  (`SCRIPTED`|`AGGRESSIVE`|`LLM`), `status` (`ACTIVE`|`ELIMINATED`), `score` and `rank` (as the
  leaderboard), `systems` (owned system count) and `configured` (the seat has an owner). The owner's
  identity and configuration are never listed.

## Replay / spectator-from-(seed, action-log)

```
GET /api/games/{gameId}/replay           → ReplayManifest { gameId, gameSeed, profile, firstTick, lastTick, tickCount }
GET /api/games/{gameId}/replay/{tick}     → ReplayFrame    { gameId, tick, status, events[], leaderboard[], reputations[], stateHash }
```

Implemented contract (E9-02 — deterministic replay; game-design 07 §5; architecture 03 §4):
- **Deterministic re-resolution, server-side.** A concluded/archived (or in-progress) match is
  replayed by re-resolving its recorded `(gameSeed, ordered action log per tick)` through the **same
  pure engine `Resolver`** the live run used (the orchestrator `MatchReplay` driver, folding the
  recorded validated batches; **one resolution path**, never a second). The driver re-asserts each
  re-derived canonical state hash against the recorded witness, so a corrupted/incompatible log fails
  loudly rather than serving a wrong frame. The action log is **never shipped to the client** — the
  server re-resolves and serves per-tick frames, keeping the client thin and the engine authoritative.
- **Manifest** (`GET …/replay`) is the scrub-bar metadata: the seekable tick range
  (`firstTick..lastTick`), the frame count (`tickCount`), and the reproducibility root (`gameSeed`)
  plus the active `profile`. An unknown match, or a match with **no resolved ticks** (created but never
  started/advanced — nothing to replay), is `404`.
- **Frame** (`GET …/replay/{tick}`) **seeks** directly to a tick: the fog-free public projection of
  that replayed tick — the tick's public `events[]` in wire shape `{ type, parties[], systemId?, tick,
  seq }`, the config-weighted `leaderboard[]` (engine `Scoring.rank` at this tick's snapshot, rank-1
  first) and the public `reputations[]` ledger, plus the lifecycle `status`. **Seeking to tick N yields
  exactly the state/events of tick N**, deterministic and order-independent of how the client got there
  (the timeline is folded once server-side; the client never replays forward). Out-of-range ticks
  **clamp** to the nearest end (a scrubbing client may drag freely), so a frame read only `404`s on an
  unknown match / empty timeline.
- **Same shapes as live (identical render).** A frame is shaped to feed the **same** frontend
  stores/signals the live STOMP path feeds (events → `EventsStore`; `leaderboard` → the same
  `LeaderboardResponse` shape; status → the tick heartbeat), so the spectator view renders replay
  identically to live. The spectator UI gains **scrub/seek/play/pause/step**, entered via the route
  query `?replay`.
- **Public-only (principle 2).** A replay frame is a strictly-public spectator projection — it carries
  only what a live spectator already saw (public events, the weighted leaderboard, the public
  reputation ledger; see *What spectators can see* for what the score does and does not reveal).
- **Fair folding.** An uncached frame is folded server-side under a global bound
  (`matches.replay_concurrency`) and a per-client one: one principal (or one client address, when
  anonymous) may have at most `matches.replay_folds_per_client` (1) folds queued or running;
  beyond that the read is `429` + `Retry-After`. Cached frames are never limited. The authoritative `GameState` is never serialised; no faction's private
  systems/fleets/stockpiles/tech ever leave the server.
- **Determinism (principle 1).** Replay re-resolves through the pure resolver from `(seed, action
  log)`; no wall-clock, no unseeded RNG enters the engine. The engine stays pure; the REST/recording
  seam lives in the server crate (`stellar-server`, `matches::replay`). Frames carry `Cache-Control: no-store` (uniform with other game-state reads).

## Sovereign (agent) configuration

```
POST /api/games/{gameId}/factions    { personaPreset|customPersona, goals, hardConstraints, modelTier, displayName?, joinCode? } → 201 { factionId, gameId, seatId, name, displayName }
GET  /api/factions/{factionId}       → FactionConfigView (owner-only sensitive fields redacted otherwise; name/displayName are public)
PATCH/api/factions/{factionId}       update standing directives and/or displayName
```

Implemented contract (security-sensitive, owner-only redaction):
- **Attach** (`POST /api/games/{gameId}/factions`) attaches a Sovereign config to a seat of the
  match and **binds the calling principal as that seat's owner**, returning
  `201 { factionId, gameId, seatId, name, displayName }`. `factionId` is the globally unique seat handle
  `gameId:seatId` (seat ids like `faction-1` repeat across matches). Seat choice: the caller's
  existing seat if they have one (re-attaching **updates** it), else a free `LLM` seat, else any
  free seat; two principals attaching concurrently always get different seats.
  🔒 **Who may take a seat** is the match's join policy (*Match lifecycle*): in an `invite` match
  the caller must be the creator or send the match's `joinCode` (compared in constant time; a
  missing or wrong code is `403` and says nothing about seats); in an `open` match any principal
  may. 🔒 **When:** a seat can only be taken **before the match first starts** (`CREATED`/`LOBBY`,
  no tick resolved); afterwards a first-time attach is `409` — nobody joins, and no seat's
  controller or persona changes, mid-match. (The first Rust server let any logged-in user claim a
  free seat of anyone's match at any time, and reloaded a running `LLM` seat with the claimant's
  persona.) The body (optional,
  ≤ 64 KiB) is `{ personaPreset|customPersona, goals[], hardConstraints[], modelTier, displayName?, joinCode? }`
  (`displayName`: *Sovereign display names* below):
  `customPersona` wins over `personaPreset`; `modelTier ∈ {SMALL,MEDIUM,LARGE}` (an orchestration
  tier, never a vendor/model name — principle 4) defaults to `agent.default_tier`. Errors: unknown
  match `404`; **no authenticated principal `401`** (the Java service answered `403`); not allowed
  by the join policy `403`; no free seat `403`; over-long text `400`; the match has started `409`
  (first-time attach, or re-configuring an owned seat while directives are frozen — below).
  The configuration is normalised into the agent runtime's `SovereignConfig` — what an `LLM` seat
  renders into its system prompt. It is **never** engine state and never enters the resolver.
- **Owner is resolved server-side, never from the body (the security crux).** The owner is the
  verified request principal (`Authorization: Bearer <jwt>`; in dev mode also `X-Owner-Token`). The
  binding is stored with the seat and mirrored in the ownership index the STOMP gate reads — one
  binding governs the live per-faction stream, the private `state?requester=` read and this
  surface. A body-supplied owner is ignored.
- **Read** (`GET /api/factions/{factionId}`) returns
  `FactionConfigView { factionId, gameId, seatId, configured, owner, name, displayName, persona, goals[], hardConstraints[], modelTier }`.
  Public identity (`factionId, gameId, seatId, configured, name, displayName`) is always present; the sensitive fields
  are populated **only** for the seat's owner. Anyone else (anonymous included) gets the redacted
  view: `owner=false`, `persona=null`, `goals/hardConstraints=[]`, `modelTier=null`. A non-owner
  read is not an error; an unknown handle is `404`.
- **PATCH directives** (`PATCH /api/factions/{factionId}`): only the present fields are applied.
  **Owner-gated** (no principal ⇒ `401`, non-owner ⇒ `403`) and **lifecycle-gated**. Authorisation is
  decided before the body is looked at.
- 🔒 **Directives are frozen from the first `start` until `CONCLUDED`.** Persona, goals, hard
  constraints and model tier can be written (attach or PATCH) only while the match is
  `CREATED`/`LOBBY`, or after it is `CONCLUDED`/`ARCHIVED`; while it is `RUNNING` **or `PAUSED`**
  the write is `409`. Pausing is therefore not a window for re-steering a Sovereign with what the
  public spectator stream showed (the first Rust server only refused while `RUNNING`). A running
  seat is never reloaded with a new configuration.
- **Not cacheable.** Every config read carries `Cache-Control: no-store`.

### Sovereign display names

A seat owner may name their Sovereign. The name is **presentation metadata**: it is stored beside
the seat's configuration (`data-model.md`), never enters the engine state, the action log or any
state hash, and engine ids stay `faction-N`. Every faction listing carries the resolved `name` —
the display name, else the default `Sovereign-N` (N = 1-based seat number): `GET …/factions`
rows, `SpectatorView.factions[].name`, `FactionConfigView.name`, the attach response and the rows
of `GET /api/me/games`. Events,
leaderboards, overlay records and replay frames keep naming factions by id; clients resolve the id
through the `name` of the faction listing (event copy, overlay legends, standings, replay).

- **Write.** `displayName` in the attach body or in a `PATCH`: a string sets it, `null` (or a
  blank string, or the seat's own default name) clears it, an absent field leaves it alone.
  Responses carry `displayName` (`null` when unset) and the resolved `name`.
  `FactionConfigView.name` and `.displayName` are public (a name is shown to everyone anyway).
- **Validation** (server-side, `matches::names`; the UI mirrors it only for early feedback). In
  order:
  1. control, format, bidirectional, zero-width and blank-rendering characters (C0/C1, U+00AD,
     U+200B–U+200F, U+2028–U+202E, U+2060–U+206F, U+FEFF, variation selectors, tag characters,
     Hangul fillers, …) are refused — `invisible_character`;
  2. the text is NFKC-normalised, trimmed, and runs of spaces collapse to one;
  3. only Unicode letters and digits, space, `-` and `'` remain acceptable — `character`;
  4. 3–24 characters — `too_short` / `too_long` (raw input over 256 bytes is `too_long` unread);
  5. at least one letter or digit — `no_letter`;
  6. it may not look like a default seat name or a seat id (`sovereign` or `faction` followed
     only by digits, ignoring case and separators) — `imitates_default`. A seat's *own* default
     name is not an error: it clears the name;
  7. it may not contain a reserved word (`names.reserved_words`, server config) as a whole word,
     or be one once separators are removed — `reserved`;
  8. it must be unique within the match under the comparison key — lower-cased, separators
     removed, and a small table of Cyrillic/Greek/Armenian look-alikes folded onto Latin — so
     `Red Fleet`, `red-fleet` and `REDFLEET` are one name — `taken`. The store enforces the same
     key (a unique index in PostgreSQL), so two concurrent writers cannot both win. The look-alike
     table is a best effort, not the full Unicode confusables data.
- **Errors.** A refused name is `400` (rules 1–7) or `409` (`taken`) with
  `detail = "displayName: <message> [<code>]"`; the message never echoes the input. A refused name
  writes nothing — a first-time attach with a refused name claims no seat.
- 🔒 **Lock.** A name can be set, changed or cleared only **before the match first starts**
  (`CREATED`/`LOBBY`, no tick resolved). From the first `start` on — `RUNNING`, `PAUSED` **and
  after `CONCLUDED`** — a name write is `409` with
  `detail = "displayName: a Sovereign can only be named before its match first starts"`. This is
  the directives lock without its thaw at the conclusion: the record of a played match (replay,
  standings, event copy) keeps the names it was played under. A `PATCH` that sends the current
  name unchanged alongside other fields is not a name write.
- 🔒 **Untrusted text.** A name is shown to everyone and typed by anyone. It is **never given to
  any agent** — not in a `WorldView`, not in a prompt, not to a scripted bot
  (`agent-io-schema.md`, *Display names*) — and a client must render it as text only (no HTML,
  no markup interpretation).

## Authentication

Two ways to obtain a principal, selected **by configuration, never by the token**:

| mode | `auth.algorithm` | tokens | keys |
| --- | --- | --- | --- |
| dev login (below) | `HS256` (default) | minted by `POST /api/auth/login` | `auth.jwt_secret` (≥ 32 bytes; a fixed dev secret only with `auth.dev_login`) |
| external issuer | `RS256` \| `ES256` \| `EdDSA` | issued by your identity provider (OIDC or any JWT issuer); the server never mints | exactly one of `auth.public_key_pem`, `auth.public_key_file` (PEM), `auth.jwks_file`, `auth.jwks_url` |

- **No algorithm confusion.** The verification algorithm is the configured one. A token whose
  header names any other `alg` (including `none`, or `HS256` signed with the public key as the
  secret) is rejected before its signature is looked at.
- **Claims checked on every token:** signature; `exp` (required); `nbf` when present; `iss` must
  equal `auth.issuer`; `aud` must contain `auth.audience` when that is configured (and is required
  then). The principal is the claim named by `auth.principal_claim` (default `sub`; e.g. `email`
  or `preferred_username`), which must be 1–128 bytes without control characters.
- **JWKS.** With `auth.jwks_url` the key set is fetched at boot and refreshed every
  `auth.jwks_refresh` (default 10 min); a token is matched to a key by `kid`. `/readyz` reports
  not-ready until a key set has been loaded. A failed refresh keeps the last good set.
- **External mode has no login endpoint**: `POST /api/auth/login` is `404`, `auth.dev_login` must be
  off, and `X-Owner-Token` is ignored.
- **Operators.** `auth.admin_principals` lists the principals that may call operator endpoints
  (tile pre-bake) and control any match. Empty by default.
- 🔒 **Dev login is refused on a public bind.** `auth.dev_login=true` lets anyone become any user
  (including an operator). The server **refuses to boot** with it unless `server.bind` is a
  loopback address or `auth.dev_login_allow_public=true` is set explicitly (a container that
  publishes the port on the host's loopback only, as the shipped `docker-compose.yml` does).

### Dev login — username-only JWT

A deliberately thin, password-less identity flow for development. It establishes the `Principal`
that every owner-gated surface already resolves (`resolveOwner` → owner-view STOMP gate). It is
**forward-compatible with Google OAuth**: the API surface and the server-side trust decisions
(`FactionOwnershipRegistry`, fog filtering) do not change — only the token *issuer* and *decoder*
are swapped (mint via Google instead of `/api/auth/login`; verify Google's JWKS instead of the
dev HMAC secret).

```
POST /api/auth/login   { username }                  → 200 { token, username, expiresAt, tokenType:"Bearer" }
GET  /api/auth/me      (Authorization: Bearer <jwt>) → 200 { username }            | 401 if no/invalid token
GET  /api/me/games     (Authorization: Bearer <jwt>) → 200 { username, games[] }   | 401 if no/invalid token
```

Implemented contract (dev auth):
- **Login** (`POST /api/auth/login`) takes **only** a `username` (no password — dev). `username`
  must match `^[A-Za-z0-9_.-]{1,32}$` (closed input; anything else → `400`). The server mints an
  **HMAC-SHA256 (HS256)** JWT with claims `sub=<username>`, `iss=<configured issuer>`, `iat`, `exp`
  (`exp = iat + configured TTL`, default 12h). Response: `{ token, username, expiresAt (ISO-8601),
  tokenType:"Bearer" }`. The signing secret is config-only (`stellar-compact.auth.jwt.secret`),
  never in the body or response. No user store: any well-formed username is accepted (a dev
  convenience; Google OAuth will gate identity later).
- **Bearer everywhere.** Authenticated calls carry `Authorization: Bearer <jwt>`. The resource
  server decodes/verifies the HS256 signature + `exp`; on success the request `Principal` is the
  `sub` claim, so the **existing** owner resolution (`Principal` wins over `X-Owner-Token`) makes a
  logged-in user the owner of any seat they attach — **no controller change**. An invalid/expired
  token on an authenticated endpoint is `401`.
- **My games** (`GET /api/me/games`) is the dashboard read: every seat the authenticated principal
  owns (read from the match store, so it survives restarts), enriched with each match's summary. Response: `{ username, games:[ { gameId, factionId, seatId, status, tick,
  gameSeed, balanceProfile, factionCount } ] }`, ascending by `gameId`. `factionId` is the
  `gameId:seatId` handle (subscribe key); `seatId` is the per-match seat (the STOMP owner-view id).
  Only games where the caller owns a seat appear — no other game's private state is exposed.
- **WebSocket auth.** The token travels in the STOMP `CONNECT` frame (`Authorization: Bearer <jwt>`,
  or `passcode`), never in the URL: `?access_token=` is refused with `400`
  (`websocket-protocol.md` — *Handshake & identity*). The server verifies it with the same decoder
  and pins the session principal. A spectator may still connect anonymously (no token, no
  owner-view), but the owner-only `/user/queue/faction/{id}/view` requires a verified token whose
  principal owns that faction.
- **Endpoint protection.** `POST /api/auth/**` and all public spectator reads (`GET /api/games/**`,
  the overlay, tiles, `/ws`) are open. `/api/me/**`, `GET /api/auth/me`, the tile pre-bake, config
  writes (`POST …/factions`, `PATCH /api/factions/**`) and the private `state?requester=` read
  require a verified principal (`401` otherwise). Match creation and `start`/`pause`/`resume`
  require one unless `auth.require_login_for_writes=false` (see *Match lifecycle*).

## Catalog / lookup

```
GET|HEAD /api/galaxy/{gameSeed}/system/{systemId}  → 200 SystemDetail | 304 | 400   (immutable; contract below)
GET /api/games/{gameId}/leaderboard           → scores/ranking   (contract under Match lifecycle, E6-01)
```

Procedural system detail:
```
SystemDetail { systemId, spectral, brightness, size,
               planets[ {orbitIndex, biome, size, groundSlots, orbitalSlots, baseYields{ENERGY,MINERALS,FOOD,TECH}} ],
               schemaVersion }
```
- `systemId` is the star id as its **unsigned decimal string** — exactly a star-list tile's
  `localId` (canonical form required; anything else → `400`). `spectral`/`brightness`/`size` equal
  the tile star's; `planets` is the seed-derived roster, innermost first (`biome` and planet `size`
  are the enum names; `baseYields` lists only the resources the planet yields).
- A pure function of `(gameSeed, systemId)`: **no live state**. Whether a system is active, who owns
  it and what is built there come from the overlay / match-state reads, never from this resource.
  That is what makes it cacheable exactly like a tile: `Cache-Control: public, max-age=31536000,
  immutable`, a strong `ETag` from `(gameSeed, systemId, schemaVersion)` (system `schemaVersion` is
  `1`), `If-None-Match` → `304`.
- **No `404` for an unknown id.** A star id is a one-way hash of the star's placement, so the server
  cannot tell from the id alone whether such a star exists in the galaxy; every 64-bit id yields a
  well-defined system. Only ids taken from a tile's `localId` are meaningful.

## Edge protections (server config)

- **Client address.** Per-client limits use the TCP peer address. `X-Forwarded-For` is honoured
  **only** when the peer is inside one of the CIDR ranges in `server.trusted_proxies` (empty by
  default ⇒ the header is ignored); the client is then the right-most address of the header that
  is not itself a trusted proxy. IPv6 clients are accounted per /64.
- **Request rate limit** (`rate_limit.*`, on by default). Each client address has a token bucket
  for `/api/**` and `/ws` upgrades (`rate_limit.requests_per_second` 30, `rate_limit.burst` 120)
  and a separate, much larger one for tiles, system detail and static files
  (`rate_limit.tile_requests_per_second` 300, `rate_limit.tile_burst` 1200). `/healthz` and
  `/readyz` are exempt. Over budget ⇒ **`429`** `problem+json` with `Retry-After` (seconds). The
  key table is bounded (`rate_limit.max_keys`) and recycles its least recently seen entries.
- **`Retry-After`** accompanies every `429` produced by a rate or fairness limit and the tile
  service's `503`.
- **`X-Request-Id`.** A client-supplied id is echoed only if it is 1–64 characters of
  `[A-Za-z0-9._-]`; anything else is replaced by a server-generated UUID (it is written to logs).
- **Security headers.** Every response: `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer`. API responses: `Content-Security-Policy: default-src 'none';
  frame-ancestors 'none'`. The served SPA (`server.static_dir`) gets a policy that fits the Angular
  build: `default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'
  data: blob:; font-src 'self' data:; connect-src 'self' ws://{host} wss://{host} {server.csp_connect_src…};
  worker-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'self';
  frame-ancestors 'none'` (`server.csp_enabled=false` removes it). The production build must not
  inline critical CSS with an `onload` handler (`angular.json`: `optimization.styles.inlineCritical:
  false`), which `script-src 'self'` would block.
- **HSTS** (`Strict-Transport-Security: max-age={server.hsts_max_age}; includeSubDomains`) is sent
  only when `server.tls_terminated=true` — i.e. the operator states that TLS is terminated in
  front of the server. It is never sent on a plain-HTTP deployment.
- **Metrics.** `GET /metrics` on the public listener is `404` unless `metrics.token` is set, and
  then requires `Authorization: Bearer <metrics.token>` (≥ 16 characters, compared in constant
  time; a user JWT is not accepted). Alternatively (or additionally) `metrics.bind` serves
  unauthenticated metrics on a separate listener meant for a private interface.
- **`GET /api/system/llm`** probes the model provider at most once at a time: concurrent requests
  share one probe.

## Conventions
- Pagination via `?cursor=`/`?fromTick=`.
- Fog of war enforced server-side on every read; never return hidden faction state to an unauthorized requester.
- Tiles are content-addressed & cacheable; game-state reads are not cached.
