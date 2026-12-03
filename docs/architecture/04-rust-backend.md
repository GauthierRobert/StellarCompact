# Architecture 04 — Rust Backend (ADR + conventions)

**Status:** accepted. Supersedes the Spring Boot 4 / Java 25 backend. The frontend stays
Angular 21. Game rules, wire contracts (`docs/specs/`) and the non-negotiable principles
(determinism, engine authority, scale discipline, provider neutrality, closed agent I/O,
numbers in config) are unchanged — only the implementation language and runtime change.

## 1. Why Rust

- **Determinism by construction.** No GC pauses, no hidden runtime; the engine crate has no
  I/O dependencies and `#![forbid(unsafe_code)]`. Exhaustive `match` over the closed
  `Action` enum replaces sealed interfaces + pattern-matching switches.
- **Performance.** Tile generation and tick resolution are CPU-bound pure functions; a
  single static binary with predictable latency serves tiles and the live stream.
- **Operational simplicity.** One ~20 MB container image, millisecond start, no JVM flags.

## 2. Workspace layout (`backend/`)

| Crate (dir) | Package | Responsibility | I/O? |
|---|---|---|---|
| `crates/engine` | `stellar-engine` | Pure domain: state, closed `Action` enum, validation, seeded RNG, resolver, scoring, victory, progression, seasons, balance profiles, canonical state hash. | **No** |
| `crates/galaxy` | `stellar-galaxy` | Procedural catalog, spiral density, systems/planets, lane graph, home placement, quadtree/Hilbert tile addressing. Bit-identical to the TypeScript client generator. | **No** |
| `crates/agent` | `stellar-agent` | Provider-neutral `ChatModel` trait (Ollama + OpenAI-compatible HTTP providers selected by config), prompt assembly, defensive response parsing, validate → single re-prompt → Hold loop. | HTTP (LLM) |
| `crates/orchestrator` | `stellar-orchestrator` | `Sovereign` trait, scripted/aggressive bots, LLM seat, `WorldView` + fog-of-war builder, four-phase tick orchestrator (tokio tasks under shared deadlines), headless match runner, replay, promotion, the pure match bootstrap (`bootstrap`: the opening state and lane network the server creates, also what the balance simulation plays on). | async |
| `crates/persistence` | `stellar-persistence` | PostgreSQL (sqlx): migrations, hash-verified state snapshots, transactional tick commit, append-only action/event log, resume, faction config + seat ownership. | Postgres |
| `crates/server` | `stellar-server` | The binary: axum REST API, STOMP-over-WebSocket hub, auth (JWT), tile cache, match service, config, observability, graceful shutdown. | HTTP/WS |

Dependency direction: `engine`, `galaxy` ← `agent` ← `orchestrator` ← `server`;
`engine` ← `persistence` ← `server`. `engine` and `galaxy` never depend on tokio, axum,
sqlx or any I/O crate (enforced by their `Cargo.toml`; reviewed in CI).

## 3. Conventions (all crates)

- **Edition 2024**, toolchain pinned in `backend/rust-toolchain.toml`. Workspace-level
  dependency versions and lints (`[workspace.dependencies]`, `[workspace.lints]`).
- `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
  must be clean. No `unwrap()`/`expect()`/`panic!` on untrusted input paths; `expect` only for
  proven invariants with a message. Library errors are `thiserror` enums.
- **Determinism (engine, galaxy):** `BTreeMap`/`BTreeSet`/sorted `Vec` only — never iterate a
  `HashMap`/`HashSet`. No wall-clock, no thread-dependent behaviour, no unseeded randomness.
  RNG is seeded from `gameSeed ⊕ tick ⊕ localSalt` via the engine RNG module. Floating-point
  math uses plain IEEE-754 `f64` operations in a fixed evaluation order; transcendental
  functions go through the `libm` crate (not platform libm) so results are identical across
  targets.
- **Wire compatibility:** JSON shapes are the contract in `docs/specs/` and what the Angular
  client consumes: `camelCase` fields, enum constants in their existing spelling, the `Action`
  discriminator field `type`. Serde attributes pin these; contract tests assert them.
- **Closed agent I/O:** agent output is parsed into the closed `Action` enum (unknown variants
  and malformed payloads are rejected, never guessed), then validated by the engine validator
  (`stellar_engine::validation`) against authoritative state.
- **Numbers live in config:** every gameplay constant comes from a balance profile
  (`crates/engine/balance/*.json`, embedded at compile time). The engine parses a profile from
  text or bytes only; reading a profile *file* is done by the host (`stellar_server::profiles`).
- **Testing:** engine resolver is test-first with golden state-hash tests and replay tests;
  galaxy has cross-language golden vectors shared with the TypeScript client; server has
  router-level integration tests; persistence tests run against a real PostgreSQL when
  `STELLAR_TEST_DATABASE_URL` is set.

## 4. Runtime architecture (server)

- **HTTP:** axum on tokio. Middleware: request id, structured tracing, compression, timeouts,
  body-size limits, CORS (config), security headers. Errors are RFC 9457 `application/problem+json`.
- **Live stream:** a native STOMP 1.2 subset over WebSocket at `/ws` (CONNECT, SUBSCRIBE,
  UNSUBSCRIBE, SEND, DISCONNECT, heart-beats, receipts) backed by per-topic `tokio::broadcast`
  channels. Owner-only `/user/queue/faction/{id}/view` is gated at SUBSCRIBE and routed only to
  sessions whose verified principal owns the seat and that were opened for that match (default
  deny). Slow consumers are dropped
  from coalescible topics rather than back-pressuring the tick loop.
- **Matches:** each running match is an actor task that owns its authoritative `GameState`.
  A tick runs the four orchestrator phases (perception → negotiation → action → resolution);
  agent calls fan out as tokio tasks under a shared per-phase deadline, stragglers are
  cancelled and Hold. Resolution is single-threaded, pure, and runs on the blocking pool.
  Each tick is committed in one PostgreSQL transaction (state + action log + events + state
  hash) **before** it is published. On boot, unfinished matches resume from the last commit.
- **Storage modes:** PostgreSQL when `STELLAR_DATABASE__URL` is set (production); an
  in-memory store otherwise (dev/demo/tests). Both sit behind the same `MatchStore` trait.
- **Tiles:** generate-on-miss bounded cache keyed by `(seed, level, hilbertIndex)`; strong
  ETag, `immutable` caching, pre-serialised and pre-compressed bodies.
- **Auth:** JWT, with the algorithm fixed by configuration (never by the token): HS256 tokens
  minted by the server itself, or RS256/ES256/EdDSA tokens from an external issuer verified
  against a PEM key or a JWKS (file or periodically refreshed URL) with issuer/audience
  checks. The dev username-only login is enabled only when `STELLAR_AUTH__DEV_LOGIN=true`,
  refuses to boot on a non-loopback bind unless `STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC=true`,
  and the server refuses to boot with the placeholder secret unless dev mode is on.
  Operators are named in `auth.admin_principals`. On the socket the token travels in the
  STOMP `CONNECT` frame, never in the URL.
- **Abuse bounds (all configuration):** per-client-address request limiter with
  trusted-proxy resolution of the client address; per-principal quotas on running and
  unfinished matches and on model seats; a per-match gate inside the global model-call
  semaphore; expiry of idle never-started / paused matches; bounded tile generation queue
  (503 + `Retry-After`); per-client replay folds; STOMP caps per address, per principal and
  for the anonymous pool, plus an idle timeout that does not depend on heart-beats; fair,
  bounded diplomatic inboxes.
- **Ops:** `/healthz` (liveness), `/readyz` (readiness incl. DB and, in external-auth mode,
  the first JWKS), `/metrics` (Prometheus; off the public listener unless a token is
  configured, or on its own bind), CSP/HSTS headers, JSON logs, graceful shutdown (stop
  ticking, flush, close sockets), multi-stage Dockerfile, configuration via `STELLAR_*`
  environment variables layered over `config/default.toml` (reference: `backend/README.md`).

## 5. Migration notes

- Maven modules map 1:1 onto crates (`agent-runtime` → `agent`, `api` + `app` → `server`).
- The normalised Flyway schema is replaced by an event-sourced store (state snapshots + append-only tick/event log); see `docs/specs/data-model.md`.
- Spring AI `ChatClient` becomes the `ChatModel` trait; provider is still pure configuration.
- STOMP destinations, REST paths and payload shapes are preserved so the Angular client is
  unaffected.
