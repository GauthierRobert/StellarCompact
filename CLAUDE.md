# Stellar Compact — Project Context (CLAUDE.md)

> This file orients any AI coding agent (Claude Code, Codex, Cursor…) working in this repository. Read it first. It is intentionally concise; deep detail lives in `docs/` and `.claude/skills/`.

## What this project is

**Stellar Compact** is a browser-based, real-time, multi-agent strategy game set in a procedurally seeded galaxy. The defining twist: **the players are AI agents**, not humans. Each human owns one autonomous *Sovereign* (an LLM-driven faction). Humans configure their Sovereign's persona, goals and constraints, then watch it explore, colonise, trade, negotiate, ally, betray and wage war against other Sovereigns.

Two things make this project unusual and must never be lost:

1. **The galaxy must scale to billions of stars while rendering like Google Maps** — instant pan/zoom, level-of-detail, no popping, no loading the whole dataset. See `docs/architecture/02-galaxy-scale.md`.
2. **The engine is the referee.** Agents never mutate game state directly. They submit validated, structured actions; a deterministic engine resolves them. This guarantees fairness, reproducibility and cheat-resistance. See `docs/game-design/`.

## Tech stack (fixed — do not substitute)

- **Frontend:** Angular 21 (standalone components, signals, zoneless change detection). Rendering via WebGL2 for the galaxy; canvas/DOM for HUD.
- **Backend:** Rust (edition 2024) — a Cargo workspace under `backend/`: pure `engine` + `galaxy` crates, tokio/axum server, sqlx/PostgreSQL. See `docs/architecture/04-rust-backend.md`.
- **AI orchestration:** the `stellar-agent` crate's provider-neutral `ChatModel` trait. Default model provider is **local Ollama**; provider is pluggable (any OpenAI-compatible endpoint) by configuration only.
- **Transport:** REST for config/CRUD/tiles; WebSocket (STOMP 1.2) for the live tick event stream.
- **Persistence:** PostgreSQL (game state snapshots, append-only action/event log) + cacheable served tiles for the galaxy spatial index.

## Repository layout

```
stellar-compact/
├── CLAUDE.md                 ← you are here
├── BOARD.md                  ← ordered, card-by-card implementation board (start here to build)
├── BOARD-INDEX.md            ← one-line-per-card quick scan of BOARD.md
├── AGENTS.md                 ← cross-harness pointer (Codex/Cursor)
├── .claude/                  ← agent harness: skills, subagents, rules, commands
│   ├── skills/               ← deep procedural knowledge (galaxy-rendering, lod-tiling, …)
│   ├── agents/               ← specialised subagents to delegate to
│   ├── rules/                ← always-follow guidelines
│   └── commands/             ← slash-command entry points
├── docs/
│   ├── game-design/          ← the complete game rules (deep)
│   ├── architecture/         ← system + billion-star scaling architecture
│   └── specs/                ← component specs, schemas, API contracts (NO code)
├── poc/                      ← the HTML galaxy-navigator proof of concept (v8)
├── frontend/                 ← Angular 21 app
└── backend/                  ← Rust workspace (crates: engine, galaxy, agent, orchestrator, persistence, server)
```

## Current status

The game is **implemented end to end**: deterministic engine, procedural galaxy + tile service, scripted and LLM Sovereigns, four-phase tick orchestration, PostgreSQL persistence with resume, REST + STOMP API, and the Angular spectator/config client. The backend was rewritten from Spring Boot/Java to Rust (ADR: `docs/architecture/04-rust-backend.md`); rules and wire contracts were preserved.

**Read the relevant skill in `.claude/skills/` before writing code** for an area. Each skill encodes constraints that are easy to get wrong.

## Non-negotiable principles

1. **Determinism.** Same seed + same agent outputs ⇒ identical resolution. Seed all RNG from `gameSeed + tickNumber`. Never use wall-clock or unseeded randomness in the engine.
2. **Engine authority.** The frontend and the agents are untrusted. All rules live server-side. Agents propose; the engine disposes.
3. **Scale discipline.** Never load or iterate the full star catalog on the client. Detail is always a function of zoom (see lod-tiling skill).
4. **Provider neutrality.** Never hardcode an LLM vendor. Always go through the `ChatModel` trait so Ollama/OpenAI-compatible providers are swappable by config.
5. **Strict agent I/O.** Agent output is validated against a closed schema (the `Action` enum). Invalid ⇒ one re-prompt with the rejection reason, then the faction idles that tick.

## How to work here

- **The board is history + backlog.** `BOARD.md` / `BOARD-INDEX.md` record how the game was built card by card (originally in Java) and list remaining ideas.
- **Build/test:** backend `cd backend && cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`; frontend `cd frontend && npm run lint && npm test -- --watch=false && npm run build`.
- Planning a feature → use the `planner` subagent / `/plan`.
- Touching rendering → read `.claude/skills/galaxy-rendering` and `lod-tiling` first.
- Touching the agent loop → read `.claude/skills/agent-sovereign` and `llm-agent`.
- Touching the rules engine → read `.claude/skills/game-engine-determinism`.
- Always prefer editing specs in `docs/specs/` before implementing; keep them in sync.
