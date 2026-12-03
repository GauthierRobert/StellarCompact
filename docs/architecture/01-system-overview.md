# Architecture 01 — System Overview

## 1. High-level shape

```
┌────────────────────────────────────────────────────────────────┐
│                         BROWSER (Angular 21)                     │
│  ┌───────────────┐   ┌──────────────┐   ┌────────────────────┐  │
│  │ Galaxy WebGL2 │   │  HUD / panels│   │ Sovereign config + │  │
│  │  renderer     │   │ (signals)    │   │ spectator views    │  │
│  └──────┬────────┘   └──────┬───────┘   └─────────┬──────────┘  │
│         │ tiles + viewport state    REST          │ WS (STOMP)  │
└─────────┼──────────────────────────┬──────────────┼────────────┘
          │ tile fetch (HTTP/CDN)     │ config/CRUD  │ live ticks
┌─────────▼──────────────────────────▼──────────────▼────────────┐
│              RUST SERVER (stellar-server · tokio / axum)         │
│  ┌────────────┐  ┌──────────────┐  ┌──────────────┐  ┌────────┐ │
│  │ Tile       │  │ Game API     │  │ Match actors  │ │ WS hub │ │
│  │ service    │  │ (REST)       │  │ + orchestrator│ │(STOMP) │ │
│  └─────┬──────┘  └──────┬───────┘  └──────┬───────┘  └───┬────┘ │
│        │                │                 │              │      │
│  ┌─────▼────────────────▼─────────────────▼──────────────▼────┐ │
│  │          Game Engine (stellar-engine — pure, deterministic) │ │
│  │   state · closed Action enum · seeded RNG · resolver        │ │
│  └─────┬───────────────────────────────────────────┬──────────┘ │
│        │                                            │            │
│  ┌─────▼─────────┐                          ┌───────▼─────────┐  │
│  │ stellar-galaxy│                          │ stellar-agent   │  │
│  │ (catalog,tiles)│                         │ (ChatModel)     │  │
│  └───────────────┘                          └───────┬─────────┘  │
└────────┬────────────────────────────────────────────┼───────────┘
         │                                             │
   ┌─────▼──────┐   ┌──────────────┐            ┌──────▼───────┐
   │ PostgreSQL │   │ Tile cache   │            │ Ollama / any │
   │ (state+log)│   │ (regenerable)│            │ OpenAI-compat│
   └────────────┘   └──────────────┘            └──────────────┘
```

## 2. Crates (Cargo workspace under `backend/`)

| Crate (dir) | Package | Responsibility | I/O? |
|---|---|---|---|
| `crates/engine` | `stellar-engine` | Pure domain: state, closed `Action` enum, validator, seeded RNG, deterministic resolver (market matching, combat, economy…), scoring, victory, balance profiles, canonical state hash. Fully unit-testable. | No |
| `crates/galaxy` | `stellar-galaxy` | Procedural galaxy generation, lane graph, home placement and the quadtree/Hilbert tile model (the billion-star machinery). | No |
| `crates/agent` | `stellar-agent` | Provider-neutral `ChatModel` trait (Ollama default, any OpenAI-compatible endpoint by config), prompt assembly, defensive parsing of agent JSON, validate → one re-prompt → Hold. | HTTP (LLM) |
| `crates/orchestrator` | `stellar-orchestrator` | `Sovereign` trait and scripted bots, fog-of-war `WorldView` builder, the four-phase tick (tokio tasks under a shared per-phase deadline), headless match runner, replay, promotion. | async |
| `crates/persistence` | `stellar-persistence` | PostgreSQL (sqlx): migrations, hash-verified state snapshots, transactional tick commit, append-only action/event log, resume, faction config + seat ownership. | Postgres |
| `crates/server` | `stellar-server` | The binary: axum REST (config/CRUD/tiles), STOMP-over-WebSocket hub (live tick stream), JWT auth, tile cache, match actors, config, observability. | HTTP/WS |

Dependency direction: `engine`, `galaxy` ← `agent` ← `orchestrator` ← `server`; `engine` ← `persistence` ← `server`.

The **engine** and **galaxy** crates are intentionally free of I/O and async (no tokio/axum/sqlx/reqwest) so they can be tested in isolation and reused (e.g. the headless match runner) without booting the server. The full ADR and conventions are in `04-rust-backend.md`.

## 3. Trust boundaries

- **Browser** and **agents** are untrusted. All rules and all authoritative state live in **engine**/**persistence**.
- The frontend receives only what a spectator/owner is allowed to see; it never receives another faction's hidden state.
- Agent output crosses the boundary as data, validated against the closed schema before it can affect anything.

## 4. Rust features that carry their weight

- **tokio tasks** — one per agent call; hundreds of agents each awaiting a slow Ollama HTTP call cost almost nothing.
- **Shared per-phase deadline (`JoinSet` + `timeout_at`)** — each tick phase spawns all agent calls under one deadline; the phase ends when all finish or the deadline fires; stragglers are aborted and Hold.
- **Ownership** — the resolver takes the previous `GameState` by value and returns the next one, so nobody observes a half-applied tick; state uses ordered collections (`BTreeMap`/`BTreeSet`) and serialises directly (serde) to the wire JSON.
- **Closed enums + exhaustive `match`** — `Action` is a closed enum; the resolver's and validator's exhaustive `match` makes a forgotten action type a compile error.
- **`#![forbid(unsafe_code)]`** in every crate; library errors are `thiserror` enums.

## 5. LLM provider placement

`stellar-agent` owns the provider-neutral `ChatModel` trait. Model provider (Ollama, or any OpenAI-compatible endpoint) is **configuration**, not code — selected by the `[agent]` section of the server config (`STELLAR_AGENT__PROVIDER`, `STELLAR_AGENT__BASE_URL`, `STELLAR_AGENT__MODELS__SMALL|MEDIUM|LARGE`, …). The agent prompt is assembled from the WorldView + persona + rules summary + the strict output schema; the response is parsed defensively and validated. Provider structured-output modes (JSON object by default, JSON Schema opt-in) are used only as a hint toward the closed `Action` schema — the trust boundary is the parser plus engine validation, with a single re-prompt fallback. See `.claude/skills/llm-agent`.

## 6. Data split: state vs catalog

Two very different data problems share the backend:
- **Game state** (factions, fleets, treaties, routes, orders, the ~hundreds–thousands of *active* systems): small, mutable, transactional → **PostgreSQL** (event-sourced: state snapshots + append-only tick/event log, see `docs/specs/data-model.md`; an in-memory store is used when no database is configured).
- **The galaxy catalog** (up to billions of stars): huge, mostly immutable, read-mostly, spatially queried → **procedural generation + a tiled spatial index served like map tiles** (`docs/architecture/02-galaxy-scale.md`).

Keeping these separate is the central architectural decision that makes the billion-star requirement tractable: only the tiny *active* subset is ever loaded into the simulation or written to the database.
