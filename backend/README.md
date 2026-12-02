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

Test fixtures under `crates/*/tests/fixtures` include reference output recorded from the
original Java engine; each directory's README explains their provenance.
