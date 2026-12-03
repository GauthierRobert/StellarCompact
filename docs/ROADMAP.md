# Roadmap

All four phases below are **implemented**. The phases were first built card by card against a
Spring Boot/Java backend (history: `BOARD.md` / `BOARD-INDEX.md`); the backend was then rewritten
as the Rust workspace under `backend/` (`docs/architecture/04-rust-backend.md`) with rules and
wire contracts preserved. Remaining ideas live as open cards at the end of `BOARD-INDEX.md`.

## Phase 0 — foundations
- [x] Game design 00–07
- [x] Architecture 01–03 (incl. billion-star scale strategy); 04 (Rust backend ADR)
- [x] Specs: agent I/O, REST, WebSocket, data model, balance config
- [x] `.claude` harness: skills, agents, rules, commands
- [x] Galaxy PoC (v8)

## Phase 1 — engine + small galaxies
- [x] `engine` crate (`stellar-engine`): state, closed `Action` enum, deterministic resolver, market, combat, economy — test-first, golden hashes
- [x] `galaxy` crate (`stellar-galaxy`): generation matching the PoC
- [x] Scripted bot Sovereigns (no LLM) to exercise the engine
- [x] Headless match runner; determinism verified via replay

## Phase 2 — agents + orchestration
- [x] `agent` crate (`stellar-agent`): `ChatModel` trait (Ollama default), prompt assembly, validation + re-prompt
- [x] `orchestrator` crate (`stellar-orchestrator`): tick loop (tokio tasks under shared per-phase deadlines)
- [x] `persistence` crate (`stellar-persistence`): PostgreSQL snapshots + append-only action/event log, resume
- [x] `server` crate (`stellar-server`): REST config/CRUD + STOMP live stream
- [x] Angular 21 app: signal camera store + canvas PoC port + HUD + spectator

## Phase 3 — scale to billions
- [x] WebGL2 instanced renderer (swap canvas, same contract)
- [x] Procedural catalog generator (server+client, identical constants)
- [x] Quadtree tile service + viewport tile fetching + active overlay layer
- [x] Floating origin; tile caching + pre-bake

## Phase 4 — progression & spectacle
- [x] Small→large galaxy progression, persistent reputation carry-over
- [x] Replay/spectator mode from (seed, action log)
- [x] Tournament/season scaffolding
