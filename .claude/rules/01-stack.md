# Always-Follow Rules — Stack & Conventions

- **Frontend:** Angular 21 — standalone components, signals, zoneless CD, WebGL2 for the galaxy. No NgModules. No Zone.js reliance.
- **Backend:** Rust (edition 2024, pinned toolchain) — Cargo workspace in `backend/`. tokio + axum for the server, sqlx for PostgreSQL. Closed enums with exhaustive `match`; `#![forbid(unsafe_code)]`; `thiserror` for library errors. Conventions: `docs/architecture/04-rust-backend.md`.
- **AI:** `stellar-agent` `ChatModel` trait; Ollama default, any OpenAI-compatible provider by config.
- **Transport:** REST for config/CRUD/tiles; WebSocket/STOMP for live deltas. Heavy star tiles ALWAYS over HTTP/CDN, never the socket.
- **Persistence:** PostgreSQL for mutable game state (bounded, active systems only) and the append-only action/event log; tiles are cacheable/regenerable; the catalog is procedural.
- **Crates:** keep `engine` and `galaxy` free of I/O and async (no tokio/axum/sqlx/reqwest) and unit-testable. I/O lives in agent/orchestrator/persistence/server.
- **Quality gates:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; frontend `npm run lint`, tests, `npm run build`.
- **Testing:** engine resolver is test-first with golden state-hash tests; galaxy keeps cross-language golden vectors with the TypeScript client; 80%+ coverage target on engine and agent.
