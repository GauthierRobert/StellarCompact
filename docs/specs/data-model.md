# Spec — Data Model (persistence)

Split per Architecture 01 §6: small mutable **game state** in PostgreSQL; the huge immutable
**catalog** is procedural (not stored). Implemented by the `stellar-persistence` crate
(`backend/crates/persistence`, sqlx; migrations in its `migrations/` directory, embedded in the
binary and applied on boot).

## PostgreSQL — event-sourced log + snapshots

The store is **event-sourced with snapshots**. The authoritative engine `GameState` is not
shredded into relational tables: it is stored whole, as the JSON the engine serialises, next to
its canonical state hash. History is an **append-only per-tick log** of the validated action
batches (the replay input) and of the public events. Nothing in the database needs to understand
the shape of the state, so engine changes never need a schema migration, and a stored state is
either bit-for-bit what the engine hashed or detectably corrupt.

```
game(id uuid pk, seed bigint, status text, tick bigint, first_tick bigint, committed_ticks bigint,
     balance_profile text, params jsonb, created_at, updated_at, version bigint)

game_snapshot(game_id fk, kind text, tick bigint, state json, state_hash text, written_at,
              pk(game_id, kind, tick))

tick_log(game_id fk, tick bigint, actions json, messages jsonb, state_hash text,
         event_count int, committed_at, pk(game_id, tick))                 -- append-only

event_log(game_id, tick, seq int, event_type text, payload jsonb,
          pk(game_id, tick, seq), fk(game_id, tick) -> tick_log)            -- append-only

faction_config(game_id fk, seat_id text, owner_principal text null, persona text, goals jsonb,
               hard_constraints jsonb, model_tier text, seat_type text,
               display_name text null, display_name_key text null, updated_at,
               pk(game_id, seat_id), unique(game_id, display_name_key) where key is not null)
```

Everything hangs off `game` with `ON DELETE CASCADE`; deleting a match is the only way its
history disappears.

### `game`
One row per match — everything about it except its state.
- `status` is the authoritative lifecycle, `CHECK`-constrained to the six engine states
  (`CREATED, LOBBY, RUNNING, PAUSED, CONCLUDED, ARCHIVED`). Pause/resume change only this column;
  the status embedded in a stored snapshot is the one that state was resolved with.
- **Tick cursor.** `first_tick` is the tick of the initial state (the first tick to be resolved);
  `committed_ticks` counts `tick_log` rows; `tick` is the tick of the `LATEST` snapshot
  (`first_tick` until the first commit, then the last committed tick). The only tick that can be
  committed next is `first_tick + committed_ticks`. A `CHECK` ties the three together.
- `params` holds the creation parameters (faction count, seat types, tick config, galaxy shape,
  …), opaque to the store. `params.galaxyShape` (`small`|`medium`|`large`|`colossal`) is the size
  class of the match's galaxy; a document without it (every match created before shapes existed)
  reads as `small`, so no migration is needed. Only the bounded active region is ever stored —
  never the catalog, whatever the shape.
- `version` is the optimistic-concurrency counter: `+1` on every status change and every tick
  commit. A write based on a stale version is refused.
- Indexes: `(created_at DESC, id DESC)` and `(status, created_at DESC, id DESC)` for keyset-paged
  listings; a partial index on `status IN ('RUNNING','PAUSED')` for the boot-time resume scan.

### `game_snapshot`
The serialised `GameState` plus `state_hash` = the engine's `sha256_hex` of its canonical form.
Every load re-hashes the decoded state and compares; a mismatch is a typed *corrupt* error,
never a silently wrong resume.

| kind | meaning | mutability |
|---|---|---|
| `INITIAL` | the state the match was created with, *before* its first tick resolved; the base every replay folds from | immutable (trigger) |
| `LATEST` | post-resolution state of the last committed tick — the resume point | replaced by every commit |
| `KEYFRAME` | post-resolution state retained every N ticks (N is service config, default 64, `0` = off) so replay can seek without folding from the start | write-once; may be deleted (it is only an optimisation) |

A partial unique index allows exactly one `INITIAL` and one `LATEST` per game; the primary key
`(game_id, kind, tick)` is also the seek index for "newest keyframe at or before tick T".

### `tick_log`
One row per resolved tick: the **validated action batch** the resolver consumed (`actions`), the
negotiation messages of the tick (`messages`, audit only — not a resolver input) and the hash of
the post-resolution state (`state_hash`, the replay witness).
- **Append-only**: triggers reject `UPDATE`, `DELETE` and `TRUNCATE` (SQLSTATE `SC001`).
- **Strictly consecutive**: a trigger rejects any insert whose tick is not
  `first_tick + committed_ticks` (SQLSTATE `SC002`), so the log can have neither gaps nor
  duplicates even if a writer bypasses the repository.

### `event_log`
The public events of each tick in resolver-emission order (`seq`). Append-only (same triggers).
`event_type` is free text — deliberately **no** `CHECK` list, so a new event kind never needs a
migration. A foreign key to `tick_log` guarantees events exist only for a committed tick. The
primary key `(game_id, tick, seq)` is the total, replay-stable order and the paging index.

**Paging contract** (`GET /api/games/{id}/events?fromTick=&limit=`). The cursor is a tick
number, so a page always ends on a tick boundary:
- returned events have `tick >= fromTick`, ordered by `(tick, seq)`; `limit` is clamped to
  `1..=1000`;
- a page contains *all* events of every tick it contains. If `limit` would cut a tick in two,
  that tick is left whole for the next page and `nextFromTick` is that tick;
- if the *first* tick alone has more than `limit` events, the page is that entire tick (the only
  case a page exceeds `limit`; a tick carries at most 10 000 events) — otherwise the cursor
  could never advance;
- otherwise `nextFromTick` is the tick after the last returned one, and `-1` when no events
  remain beyond the page.

Following `nextFromTick` until `-1` yields every event exactly once, in order.

### `faction_config`
Sovereign configuration (persona, goals, hard constraints, orchestration `model_tier`,
`seat_type`) and **seat ownership** — the registry behind owner-only views and the per-faction
WebSocket gate. `seat_id` is the engine faction id of the seat (unique per game).
`owner_principal` is the verified principal that owns the seat (`NULL` = unclaimed / AI-only),
indexed for "which seats does this principal own". Configuration is never engine state: it is
outside the hashed `GameState` and never reaches the resolver (principle 1).

`display_name` (migration `0002_faction_display_name.sql`) is the owner's validated, normalised
**display name** of the seat (`NULL` = the default `Sovereign-N`); `display_name_key` is its
comparison key (lower-cased, separators removed, look-alikes folded — `rest-api.md`, *Sovereign
display names*). Both are set or both are `NULL` (a `CHECK`), lengths are bounded by `CHECK`s, and
the partial unique index `faction_config_display_name_uq (game_id, display_name_key)` makes "unique
within a match" hold for concurrent writers and for several server processes; a violation surfaces
as the `DisplayNameTaken` conflict. An upsert of the configuration never touches the name; the
name has its own write (`FactionConfigRepository::set_display_name`). The memory store keeps the
same pair per seat and checks the same key under its lock. Names are presentation metadata: they
are not in `game_snapshot.state`, `tick_log` or `event_log`, and no state hash depends on them.

**Not stored: the spectator delay.** `spectator.delay_ticks` adds no column. What spectators may
see of an unfinished match is derived from `game.committed_ticks` (`firstTick + max(0, committed −
N)`) and, when a match is loaded, rebuilt from `game_snapshot` keyframes + `tick_log` up to that
delayed head; the pending queue lives in memory only.

### Why `json` for two columns
`game_snapshot.state` and `tick_log.actions` are `json`, not `jsonb`. `jsonb` normalises numbers
through `numeric`, which has no negative zero: `-0.0` is read back as `0.0`. The engine's
canonical hash distinguishes the two, so a state containing `-0.0` would fail its own hash check
on resume, and a replayed action batch could resolve differently from the live run. `json`
stores the text verbatim: what was hashed is exactly what is read back (and parsed with
correctly-rounded float parsing, so every `f64` round-trips bit-for-bit). The remaining
documents (`params`, `messages`, event payloads, goals/constraints) are not hash inputs and use
`jsonb`.

## Procedural catalog (NOT stored)
- A star at (seed, coords) is derived by hash; only **active** systems exist in the database, as
  entries of the snapshot's `GameState.systems`.
- Promotion: colonising a procedural star adds an active system (with its planets/buildings) to
  the state; it is persisted with the tick that promoted it.
- Demotion: an abandoned active system is dropped from the state, reverting to pure procedural
  scenery.

### Natural lane graph (procedural, NOT stored) — E2-03

The **natural lanes** of game-design 01 §3 (the static travel skeleton) are part of
the procedural catalog: a pure function of `(seed, region)`, regenerated on demand,
never persisted. This is distinct from the routes in `GameState.routes`, which are the
faction-*activated* trade/military layer (game-design 01 §3 "established routes").

- **Input:** the set of stars in a bounded **playable region** (E2-01 cells), plus the
  game seed. The galaxy module builds the graph; it does not iterate the whole catalog
  (principle 3).
- **Edges (lanes):** undirected, built by **proximity** — each star links to its
  nearest neighbours (k-nearest within a max radius). Determinism: neighbour selection
  is by distance then a `SeedHash`-derived deterministic tiebreak, so equal-distance
  ties resolve identically per seed.
- **Connectivity guarantee:** proximity edges alone can leave isolated stars/clusters.
  After building them we add **MST-style bridging lanes** (a deterministic minimum
  spanning forest over the components, shortest cross-component link first, ties broken
  by the same seeded order) so the region's graph is **connected** — pathfinding
  (E1-09) always has a path between any two region systems.
- **Lane length = travel ticks:** derived from the Euclidean distance between the two
  star coords via a configured `LANE_TICKS_PER_UNIT` factor, rounded deterministically,
  **minimum 1 tick**. Length is monotonic with distance.
- **Consumer (E1-09):** the graph exposes immutable adjacency lookup (`star id ->
  lanes`) and a separated, deterministic shortest-path helper (Dijkstra by summed lane
  ticks) so fleet travel ETAs and interception are reproducible.
- **Tunables** (`GalaxyConstants`, part of the determinism contract — not the balance
  profile, since they shape the fixed map skeleton like `CELL_SIZE`): max neighbours
  per star, max lane radius, ticks-per-distance-unit.

## Object store / CDN (tiles)
- Precomputed/cached tile payloads keyed by (seed, level, x, y, schemaVersion).
- Immutable for scenery; regenerable from seed at any time (cache is an optimisation, not a source of truth).

## Transactional tick commit + resume

A resolved tick is persisted as **one atomic unit** before it is published (architecture 03 §6,
architecture 04 §4). `GameRepository::commit_tick` runs, in a single transaction:

1. lock the `game` row (`FOR NO KEY UPDATE`) and check the commit against it — the tick must be
   the next consecutive one, the game must be `RUNNING`, the resulting status must be `RUNNING`
   or a legal move out of it, and an optional expected `version` must match;
2. insert the `tick_log` row (actions, messages, post-resolution state hash);
3. bulk-insert the tick's events (one `INSERT … SELECT FROM UNNEST`);
4. replace the `LATEST` snapshot, and insert a `KEYFRAME` when the tick is due;
5. advance the `game` row (`tick`, `committed_ticks`, `status`, `version`).

Any failure rolls the whole tick back: there is never a log row without its state, a state
without its events, or a half-advanced cursor. The row lock serialises commits **per game**;
commits to different games run in parallel. Default `READ COMMITTED` isolation is sufficient
because every decision is made under that lock.

- **Idempotency.** Committing a tick that is already committed is refused with a typed
  *conflict* (`TickAlreadyCommitted`) and changes nothing, so a commit whose acknowledgement was
  lost can simply be retried. A tick that skips ahead is refused (`TickGap`).
- **Engine types only.** The repository takes the engine `GameState` (pre-serialised and hashed
  once as a `StateSnapshot`) plus opaque JSON for actions, messages and events. Persistence has
  no orchestrator dependency and the engine stays pure.
- **Resume.** On boot the server scans `RUNNING`/`PAUSED` games and loads each `LATEST` snapshot
  (hash-verified). The snapshot is the post-resolution state of the last committed tick; the
  next tick to resolve is `first_tick + committed_ticks`.
- **Replay.** Load the newest `KEYFRAME` at or before the target tick (else `INITIAL`), then
  fold the `tick_log` actions through the same pure resolver, checking each re-derived state
  hash against the logged witness. An `INITIAL` base is a pre-resolution state (fold from its
  own tick); a `KEYFRAME` is post-resolution (fold from the tick after it).

## Determinism note
`(seed, INITIAL snapshot, tick_log)` fully reconstructs any tick; `LATEST` and `KEYFRAME`
snapshots are derived data that make resume and seeking cheap, each guarded by its state hash.
The public `event_log` is the record served to spectators, not a source of authoritative state.
