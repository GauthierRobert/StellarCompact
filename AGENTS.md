# AGENTS.md

Cross-harness entry point (Codex, Cursor, OpenCode, Gemini, etc.). The canonical project context lives in **`CLAUDE.md`** — read it first, then this file's quick rules.

## Quick rules for any agent

- **Stack is fixed:** Angular 21 (signals, zoneless, WebGL2) + Rust (edition 2024) Cargo workspace under `backend/` (tokio/axum server, sqlx/PostgreSQL) + the `stellar-agent` crate's provider-neutral `ChatModel` trait (Ollama default, any OpenAI-compatible endpoint by config). Do not substitute frameworks. Backend ADR + conventions: `docs/architecture/04-rust-backend.md`.
- **The game is implemented end to end.** Read the matching skill in `.claude/skills/` before changing an area, and keep `docs/specs/` in sync (specs before code).
- **Quality gates:** backend `cd backend && cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`; frontend `cd frontend && npm run lint && npm test -- --watch=false && npm run build`.
- **Determinism & engine authority are sacred.** See `CLAUDE.md` → "Non-negotiable principles".
- **Billion-star rule:** the client never loads the full catalog. Detail is a function of zoom. See `docs/architecture/02-galaxy-scale.md`.

## Where things are

- **Implementation board (history + backlog): `BOARD.md`** — the cards the game was built from (originally against a Java backend; the backend now lives in the Rust workspace under `backend/`), plus remaining ideas. `BOARD-INDEX.md` is the quick-scan card list.
- Backend: `backend/` (crates `engine`, `galaxy`, `agent`, `orchestrator`, `persistence`, `server`); frontend: `frontend/`
- Game rules: `docs/game-design/`
- Architecture (incl. scaling): `docs/architecture/`
- Specs, schemas, API contracts: `docs/specs/`
- Skills (deep procedural knowledge): `.claude/skills/`
- Subagents: `.claude/agents/`
- HTML proof of concept: `poc/`
