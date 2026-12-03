# backend/ — Rust workspace

| Crate | Package | Role |
|---|---|---|
| `crates/engine` | `stellar-engine` | Pure deterministic rules: state, closed `Action` enum, validator, resolver, scoring, victory, balance profiles, canonical state hash. No I/O. |
| `crates/galaxy` | `stellar-galaxy` | Procedural catalog, lanes, home placement, quadtree/Hilbert tile addressing. Bit-identical to the TypeScript client generator. No I/O. |
| `crates/agent` | `stellar-agent` | Provider-neutral LLM runtime: `ChatModel`, prompt assembly, defensive parsing, validate → one re-prompt → Hold. |
| `crates/orchestrator` | `stellar-orchestrator` | Sovereigns (scripted bots, LLM seat), fog-of-war `WorldView`, four-phase tick orchestrator, headless runner, replay. |
| `crates/persistence` | `stellar-persistence` | PostgreSQL store: hash-verified snapshots, append-only tick/event log, transactional tick commit. |
| `crates/server` | `stellar-server` | The binary: REST API, STOMP hub, auth, tile service, match actors, observability. |

Architecture and conventions: `../docs/architecture/04-rust-backend.md`.

```bash
cargo run -p stellar-server                 # needs STELLAR_AUTH__JWT_SECRET or STELLAR_AUTH__DEV_LOGIN=true
cargo test --workspace                      # set STELLAR_TEST_DATABASE_URL to include PostgreSQL tests
cargo clippy --workspace --all-targets -- -D warnings
```

Container image: the repository-root `Dockerfile` builds this workspace with the pinned
toolchain (`rust-toolchain.toml`, also named in the Dockerfile's `RUST_VERSION` and in CI) into
a distroless, non-root image together with the Angular client. Migrations
(`crates/persistence/migrations`) are embedded in the binary; `config/default.toml` is not
shipped because it only mirrors the built-in defaults. Build, run and production settings are
in the "Deploy" section of `../README.md`.

Test fixtures under `crates/*/tests/fixtures` include reference output recorded from the
original Java engine; each directory's README explains their provenance.

## Configuration

Every setting has a default in `crates/server/config/default.toml` (kept equal to
`Settings::default()` by a test) and is overridden by an environment variable named
`STELLAR_<SECTION>__<KEY>` (two underscores between section and key), e.g.
`STELLAR_SERVER__BIND=0.0.0.0:8080`. Lists are comma-separated; durations take `10s`, `5m`,
`7days`. Invalid combinations refuse to boot with a message naming the key. The tables below
cover the operational and security settings; the file itself documents the rest.

### Network edge (`server`, `rate_limit`, `metrics`)

| Variable | Default | Meaning |
|---|---|---|
| `STELLAR_SERVER__BIND` | `127.0.0.1:8080` | Listen address. Loopback by default; the container image sets `0.0.0.0:8080`. |
| `STELLAR_SERVER__TRUSTED_PROXIES` | *(none)* | Peers (IPs or CIDRs) whose `X-Forwarded-For` is believed. From any other peer the header is ignored and the socket address is the client address. Set it when running behind a reverse proxy, or every client shares the proxy's budget. |
| `STELLAR_SERVER__TLS_TERMINATED` | `false` | TLS is terminated in front of the server: enables `Strict-Transport-Security`. |
| `STELLAR_SERVER__HSTS_MAX_AGE` | `365days` | HSTS `max-age` (only sent when `tls_terminated`). |
| `STELLAR_SERVER__CSP_ENABLED` | `true` | Send the `Content-Security-Policy` the bundled Angular client is built for. |
| `STELLAR_SERVER__CSP_CONNECT_SRC` | *(none)* | Extra `connect-src` origins (e.g. a tile CDN). `'self'` and the same-host WebSocket are always allowed. |
| `STELLAR_RATE_LIMIT__ENABLED` | `true` | Per-client-address request limiter (429 + `Retry-After`). |
| `STELLAR_RATE_LIMIT__REQUESTS_PER_SECOND` / `__BURST` | `30` / `120` | Token bucket for API requests, per client address. |
| `STELLAR_RATE_LIMIT__TILE_REQUESTS_PER_SECOND` / `__TILE_BURST` | `300` / `1200` | Separate, larger bucket for galaxy tiles. |
| `STELLAR_RATE_LIMIT__MAX_KEYS` | `100000` | Bound on tracked client addresses. When full, entries that carry no information are swept and otherwise the least recently seen one is recycled — a flood of new addresses never locks out active clients. |
| `STELLAR_METRICS__BIND` | *(unset)* | Serve `/metrics` on this separate address (keep it private). |
| `STELLAR_METRICS__TOKEN` | *(unset)* | Serve `/metrics` on the main listener to `Authorization: Bearer <token>` only. With neither key set, `/metrics` is 404. |

### Authentication (`auth`)

| Variable | Default | Meaning |
|---|---|---|
| `STELLAR_AUTH__ALGORITHM` | `HS256` | `HS256` (the server mints its own tokens), or `RS256` / `ES256` / `EdDSA` (tokens come from an external issuer; the server only verifies). The algorithm is chosen here, never by a token's header. |
| `STELLAR_AUTH__JWT_SECRET` | *(unset)* | HS256 secret, at least 32 bytes. Required for HS256 unless `dev_login`. |
| `STELLAR_AUTH__JWKS_URL` | *(unset)* | External mode: the issuer's JWKS endpoint (use https). Fetched at boot — readiness waits for the first key set — and every `jwks_refresh`. |
| `STELLAR_AUTH__JWKS_FILE` / `__PUBLIC_KEY_FILE` / `__PUBLIC_KEY_PEM` | *(unset)* | External mode alternatives: a JWKS document on disk, or one PEM public key. Exactly one key source must be set. |
| `STELLAR_AUTH__JWKS_REFRESH` | `10m` | JWKS re-fetch interval. A failed refresh keeps the previous keys. |
| `STELLAR_AUTH__ISSUER` | `stellar-compact-dev` | Required `iss`. |
| `STELLAR_AUTH__AUDIENCE` | *(unset)* | Required `aud` when set; set it in external mode so tokens minted for another application of the same issuer are refused. |
| `STELLAR_AUTH__PRINCIPAL_CLAIM` | `sub` | Claim that names the principal (e.g. `preferred_username`). |
| `STELLAR_AUTH__ADMIN_PRINCIPALS` | *(none)* | Operators: may control any match (including the demo) and pre-bake tiles. |
| `STELLAR_AUTH__DEV_LOGIN` | `false` | Username-only login and `X-Owner-Token`. Development only; incompatible with external mode. |
| `STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC` | `false` | Dev login refuses to boot on a non-loopback bind unless this is `true`. Only set it when something else (a loopback-only published port, a private network) keeps strangers out. |

External issuer example (any OIDC provider):

```bash
STELLAR_AUTH__ALGORITHM=RS256 \
STELLAR_AUTH__JWKS_URL=https://id.example.com/.well-known/jwks.json \
STELLAR_AUTH__ISSUER=https://id.example.com/ \
STELLAR_AUTH__AUDIENCE=stellar-compact \
STELLAR_AUTH__ADMIN_PRINCIPALS=ops@example.com \
cargo run -p stellar-server
```

In this mode `POST /api/auth/login` is 404; clients present the issuer's token as
`Authorization: Bearer` (REST) and in the STOMP `CONNECT` frame.

### Matches, seats and quotas (`matches`, `agent`, `tick`)

| Variable | Default | Meaning |
|---|---|---|
| `STELLAR_MATCHES__MAX_RUNNING_PER_PRINCIPAL` | `4` | Running matches one creator may have (429 beyond). |
| `STELLAR_MATCHES__MAX_UNFINISHED_PER_PRINCIPAL` | `16` | Matches not yet concluded one creator may have. |
| `STELLAR_MATCHES__MAX_LLM_SEATS_PER_PRINCIPAL` | `16` | Model-driven seats across one creator's unfinished matches. |
| `STELLAR_MATCHES__IDLE_ARCHIVE_AFTER` | `7days` | A match left in CREATED/LOBBY (never started) this long is deleted; one left PAUSED is concluded and archived. `0s` disables. |
| `STELLAR_MATCHES__REPLAY_FOLDS_PER_CLIENT` | `1` | Concurrent replay folds per principal or client address (429 beyond), within `replay_concurrency`. |
| `STELLAR_AGENT__MAX_CONCURRENCY_PER_MATCH` | `2` | Model calls one match may have in flight, within the global `agent.max_concurrency`, so one match cannot starve the others. |
| `STELLAR_TICK__INBOX_MAX_MESSAGES` | `64` | Messages kept per recipient per tick. |
| `STELLAR_TICK__INBOX_MAX_MESSAGES_PER_SENDER` | `4` | Messages one sender may deliver to one recipient per tick. |
| `STELLAR_TICK__INBOX_MAX_CHARS` | `4000` | Character budget per inbox, shared fairly between senders. |

### Spectators and display names (`spectator`, `names`)

| Variable | Default | Meaning |
|---|---|---|
| `STELLAR_SPECTATOR__DELAY_TICKS` | `0` | Spectator delay: everything public about an unfinished match (summary tick, `/state`, leaderboard, factions, overlay, events, replay, the public STOMP topics) shows the match as it was this many resolved ticks ago; owner-only `WorldView`s stay live. `0` = live. Flushed when a match concludes. At most `1024`. Not persisted: after a restart the delayed view is rebuilt from the stored log, so a larger value costs up to that many re-resolved ticks per match load. Reported to clients as `GameSummary.spectatorDelayTicks`. |
| `STELLAR_NAMES__RESERVED_WORDS` | `[admin, administrator, moderator, operator, official, system, server, engine, referee, spectator, stellar]` | Words a Sovereign display name may not contain as a whole word (or be, with separators removed); compared case-insensitively. At most 256 entries. As an environment variable: a bracketed list, e.g. `[root,staff]`. The other name rules (3–24 characters, letters/digits/space/`-`/`'`, no invisible or bidirectional characters, unique per match, no imitation of `Sovereign-N`) are fixed by the contract in `docs/specs/rest-api.md`. |

### Tiles (`tiles`) and the live stream (`stomp`)

| Variable | Default | Meaning |
|---|---|---|
| `STELLAR_TILES__MAX_PENDING_GENERATIONS` | `256` | Tile generations queued or running; a miss beyond it is 503 + `Retry-After`. |
| `STELLAR_TILES__BUSY_RETRY_AFTER` | `1s` | The `Retry-After` of that 503. |
| `STELLAR_STOMP__IDLE_TIMEOUT` | `60s` | A session that negotiated no client heart-beat (`heart-beat:0,0`) is closed after this long without a frame or WebSocket pong. |
| `STELLAR_STOMP__MAX_SESSIONS_PER_IP` | `32` | Live sessions per client address (429 at upgrade). |
| `STELLAR_STOMP__MAX_SESSIONS_PER_PRINCIPAL` | `16` | Live sessions per authenticated principal. |
| `STELLAR_STOMP__MAX_ANONYMOUS_SESSIONS` | `8000` | Pool for unauthenticated spectators; must be below `stomp.max_sessions` so signed-in users keep headroom. |
