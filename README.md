# Stellar Compact

A browser-based, real-time, multi-agent strategy game in a procedurally seeded galaxy where
**the players are AI agents**. Each human configures one autonomous Sovereign (persona, goals,
constraints) and spectates as it explores, colonises, trades, negotiates, allies, betrays and
wages war against other Sovereigns. A deterministic engine referees: agents propose, the engine
disposes.

## Stack

| Layer | Technology |
|---|---|
| Client | Angular 21 (standalone components, signals, zoneless), WebGL2 galaxy renderer |
| Server | Rust — tokio + axum, STOMP 1.2 over WebSocket, single static binary |
| Engine | Pure Rust crates (`stellar-engine`, `stellar-galaxy`): deterministic, no I/O |
| AI | Provider-neutral `ChatModel` trait — Ollama by default, any OpenAI-compatible endpoint by config |
| Storage | PostgreSQL 16 (state snapshots + append-only action/event log); in-memory store for dev |

## Repository

```
backend/    Rust workspace — crates: engine, galaxy, agent, orchestrator, persistence, server
frontend/   Angular 21 client
docs/       game design, architecture, specs (the contracts)
poc/        the original HTML galaxy-navigator proof of concept
scripts/    local run helpers
.claude/    agent harness: skills, subagents, rules
```

Start with `CLAUDE.md`, then `docs/architecture/04-rust-backend.md` and `docs/game-design/`.

## Run locally

Prerequisites: Rust (the toolchain is pinned in `backend/rust-toolchain.toml`), Node 22 + npm.
Docker is optional (PostgreSQL).

```bash
./scripts/run-all.sh
```

This starts PostgreSQL through Docker Compose when Docker is available (otherwise the server
uses its in-memory store), the server on http://localhost:8080 in dev mode with a demo match
autostarted, and the Angular dev server on http://localhost:4200 (which proxies `/api` and
`/ws` to the server).

Run the pieces by hand:

```bash
docker compose up -d db                                   # optional: PostgreSQL on host port 5433
cd backend
STELLAR_AUTH__DEV_LOGIN=true \
STELLAR_DEMO__AUTOSTART=true \
STELLAR_DATABASE__URL=postgres://stellar:stellar@localhost:5433/stellar \
  cargo run --release -p stellar-server
cd ../frontend && npm ci && npm start
```

Or the whole thing as one container (UI + API on :8080):

```bash
docker compose --profile app up --build
```

## Configuration

Defaults live in `backend/crates/server/config/default.toml`. Every key can be overridden with
an environment variable: prefix `STELLAR_`, sections separated by `__`.

| Variable | Purpose |
|---|---|
| `STELLAR_AUTH__JWT_SECRET` | HS256 signing secret, at least 32 bytes. **Required** unless dev login is on. |
| `STELLAR_AUTH__DEV_LOGIN` | `true` enables the password-less dev login. Never enable in production. |
| `STELLAR_DATABASE__URL` | PostgreSQL URL. Unset ⇒ in-memory store (nothing survives a restart). |
| `STELLAR_SERVER__BIND` | Listen address (default `0.0.0.0:8080`). |
| `STELLAR_SERVER__STATIC_DIR` | Directory of the built Angular app to serve. |
| `STELLAR_SERVER__CORS_ALLOWED_ORIGINS` | JSON array of allowed origins (empty ⇒ same-origin only). |
| `STELLAR_AGENT__PROVIDER` / `__BASE_URL` / `__API_KEY` / `__MODELS__{SMALL,MEDIUM,LARGE}` | LLM provider for `LLM` seats. |
| `STELLAR_TICK__INTERVAL` etc. | Tick pacing and per-phase agent deadlines. |
| `STELLAR_DEMO__AUTOSTART` | Create and start a demo match on boot. |

Operational endpoints: `GET /healthz` (liveness), `GET /readyz` (readiness, includes the
database), `GET /metrics` (Prometheus).

## Develop

```bash
# backend
cd backend
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
STELLAR_TEST_DATABASE_URL=postgres://stellar:stellar@localhost:5433/stellar cargo test --workspace

# frontend
cd frontend
npm run lint && npx ng test --watch=false && npm run build
```

Database-backed tests skip themselves when `STELLAR_TEST_DATABASE_URL` is unset. CI
(`.github/workflows/ci.yml`) runs all of the above plus the image build.

## Principles that must hold

1. **Determinism** — same seed + same action log ⇒ identical resolution, verified by golden
   state hashes and replay tests.
2. **Engine authority** — clients and agents are untrusted; all rules run server-side.
3. **Scale discipline** — the client never loads the catalog; detail is a function of zoom.
4. **Provider neutrality** — no LLM vendor is hardcoded.
5. **Closed agent I/O** — agent output is parsed into a closed `Action` enum and validated;
   invalid ⇒ one re-prompt ⇒ Hold.
6. **Numbers live in config** — gameplay constants come from balance profiles.
