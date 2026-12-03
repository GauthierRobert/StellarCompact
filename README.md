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

Or the whole thing as one container (UI + API on http://127.0.0.1:8080, dev mode, PostgreSQL
included) — see [Deploy](#deploy):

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
| `STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC` | Dev login refuses to boot on a non-loopback bind unless this is `true` (needed in a container; only safe when the published port is loopback-only). |
| `STELLAR_DATABASE__URL` | PostgreSQL URL. Unset ⇒ in-memory store (nothing survives a restart). |
| `STELLAR_SERVER__BIND` | Listen address (default `127.0.0.1:8080`; the container image sets `0.0.0.0:8080`). |
| `STELLAR_SERVER__STATIC_DIR` | Directory of the built Angular app to serve. |
| `STELLAR_SERVER__CORS_ALLOWED_ORIGINS` | JSON array of allowed origins (empty ⇒ same-origin only). |
| `STELLAR_AGENT__PROVIDER` / `__BASE_URL` / `__API_KEY` / `__MODELS__{SMALL,MEDIUM,LARGE}` | LLM provider for `LLM` seats. |
| `STELLAR_TICK__INTERVAL` etc. | Tick pacing and per-phase agent deadlines. |
| `STELLAR_DEMO__AUTOSTART` | Create and start a demo match on boot. |

Operational endpoints: `GET /healthz` (liveness), `GET /readyz` (readiness, includes the
database), `GET /metrics` (Prometheus; only served when `STELLAR_METRICS__BIND` or
`STELLAR_METRICS__TOKEN` is set). The full list of settings is in `backend/README.md`.

## Deploy

One image holds the server binary and the built Angular client: distroless
(`gcr.io/distroless/cc-debian12:nonroot`), runs as uid 65532, no shell, about 62 MB (17 MB
compressed). SQL migrations are embedded and applied at boot; no config file is needed — every
setting is a `STELLAR_*` environment variable. The image binds `0.0.0.0:8080`, serves the SPA
from `/app/web`, logs JSON to stdout, stops cleanly on SIGTERM, and carries a `HEALTHCHECK`
(`/app/healthcheck` → `GET /readyz`).

```bash
docker build -t stellar-compact:local .
```

Behind a TLS-intercepting proxy, pass the proxy and its CA for the build only (nothing of it
is kept in the image):

```bash
docker build --network host --build-arg HTTPS_PROXY="$HTTPS_PROXY" --build-arg NO_PROXY="$NO_PROXY" \
  --secret id=ca_bundle,src=/path/to/ca-bundle.crt -t stellar-compact:local .
```

### Local stack (dev mode)

```bash
docker compose --profile app up --build -d --wait   # PostgreSQL + app, both on 127.0.0.1 only
curl -f http://127.0.0.1:8080/healthz               # {"status":"ok"}
curl -f http://127.0.0.1:8080/readyz
docker compose restart app                          # running matches resume from PostgreSQL
docker compose --profile app down                   # add -v to drop the database volume
```

`docker-compose.yml` is a development setup: username-only dev login, a demo match, a
well-known database password. That is acceptable only because both ports are published on
`127.0.0.1`. The container itself has to listen on `0.0.0.0`, so the compose file sets
`STELLAR_AUTH__DEV_LOGIN_ALLOW_PUBLIC=true`; without it the server refuses to boot with dev
login on a non-loopback bind. `STELLAR_HTTP_PORT` / `STELLAR_DB_PORT` move the host ports
(defaults 8080 / 5433). End-to-end check against the running stack (needs Playwright):

```bash
cd frontend && BASE_URL=http://127.0.0.1:8080 REQUIRE_CSP=1 NODE_PATH=$(npm root -g) node e2e/smoke.mjs
```

### Production

Do not reuse the compose file. Run the same image with **no** `DEV_LOGIN` variables, a real
database, and one of the two token modes:

```bash
# (a) external identity provider (recommended): the server only verifies tokens
docker run -d --name stellar --restart unless-stopped \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -p 8080:8080 \
  -e STELLAR_DATABASE__URL='postgres://stellar:<password>@<db-host>:5432/stellar' \
  -e STELLAR_AUTH__ALGORITHM=RS256 \
  -e STELLAR_AUTH__JWKS_URL=https://id.example.com/.well-known/jwks.json \
  -e STELLAR_AUTH__ISSUER=https://id.example.com/ \
  -e STELLAR_AUTH__AUDIENCE=stellar-compact \
  -e STELLAR_AUTH__ADMIN_PRINCIPALS=ops@example.com \
  -e STELLAR_SERVER__TRUSTED_PROXIES=<reverse-proxy-ip-or-cidr> \
  -e STELLAR_SERVER__TLS_TERMINATED=true \
  stellar-compact:local

# (b) shared secret: HS256 tokens signed with this secret by your own login service
  -e STELLAR_AUTH__JWT_SECRET="$(openssl rand -base64 48)" \
  -e STELLAR_AUTH__ISSUER=<your-issuer>
```

| Required | Why |
|---|---|
| `STELLAR_DATABASE__URL` | Without it the in-memory store is used and nothing survives a restart. |
| `STELLAR_AUTH__JWT_SECRET` (≥ 32 bytes) **or** `STELLAR_AUTH__ALGORITHM` + one key source (`__JWKS_URL`, `__JWKS_FILE`, `__PUBLIC_KEY_FILE`, `__PUBLIC_KEY_PEM`) | The server exits with code 2 and a message naming the key when neither is set. |
| `STELLAR_AUTH__ISSUER` (and `__AUDIENCE` with an external issuer) | Tokens for another issuer/application are refused. |

With dev login off, `POST /api/auth/login` is 404 and every write needs a bearer token. Put a
TLS-terminating reverse proxy in front (it must pass WebSocket upgrades on `/ws`) and set
`STELLAR_SERVER__TRUSTED_PROXIES` / `STELLAR_SERVER__TLS_TERMINATED` so rate limits see the
real client address and HSTS is sent. For LLM seats set `STELLAR_AGENT__PROVIDER`,
`STELLAR_AGENT__BASE_URL` and, if needed, `STELLAR_AGENT__API_KEY`. Point the orchestrator's
liveness probe at `/healthz` and readiness at `/readyz`. Run a single replica: matches tick
inside the server process and multi-instance operation has not been verified.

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
