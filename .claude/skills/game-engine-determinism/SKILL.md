---
name: game-engine-determinism
description: Use when implementing or modifying the game rules engine — the deterministic resolver, the closed Action enum, seeded RNG, fixed resolution order, market matching, combat, economy, or anything in the Rust engine crate (backend/crates/engine, `stellar-engine`). Read BEFORE writing any engine code. Violating determinism breaks replay, testing, and fairness.
---

# Game Engine Determinism

The engine is the authoritative referee. It must be **pure and deterministic**: same seed + same agent action stream ⇒ identical resolution, byte for byte. This underpins replay, reproducible tests, and cheat-resistance.

## Hard rules
1. **No I/O, no async runtime, no wall-clock, no unseeded randomness in the engine crate.** It is plain Rust with `#![forbid(unsafe_code)]` and no tokio/axum/sqlx/reqwest dependency; `tests/purity.rs` scans the sources for forbidden APIs (`std::time`, `HashMap`, `std::thread`, `rand::`, `tokio`, …).
2. **Seed all RNG** from `gameSeed ⊕ tick ⊕ localSalt` (e.g. a battle key). Use `stellar_engine::rng::rng(game_seed, tick, SaltDomain::…, key)` to construct a `DeterministicRng` (the engine's own SplitMix64) per use-site. Never the `rand` crate or any OS/thread randomness.
3. **Fixed resolution order** (see game-design 03 §"Resolution order"): treaty/war state → espionage → movement/interception → combat → blockade/raid → construction/research/terraform → colonisation → market match/escrow → production/upkeep/population/attrition → influence → events. Within a category: by faction id, then submission order. The schedule is `resolve::ResolutionStep`; the comparator is `resolve::resolution_order`. Use `BTreeMap`/`BTreeSet`/sorted `Vec` only — never iterate a `HashMap`/`HashSet`.
4. **Closed action set as an enum.** `enum Action { Explore { .. }, Colonize { .. }, … }` (`action` module). Validator and resolver use an exhaustive `match` with no wildcard arm — a new variant is a compile error until handled. An unknown wire `type` deserialises to the inert `Action::Unknown`, never guessed into another action.
5. **The resolver owns the state it advances.** `Resolver::resolve_result` takes the previous `GameState` by value, mutates it in place and returns it, so nobody observes a half-applied tick; a caller that needs the old snapshot clones it first. All spends/gains go through the tick-wide `SpendLedger`, settled once.
6. **Validate before resolve.** `validation::validator::validate(&state, &actor, &action, &profile, &network)` returns `ValidationResult::Valid` or `Rejected(Rejection)`; rejected actions never touch state. The resolver still re-checks what it needs and never panics.
7. **Floats:** plain IEEE-754 `f64` in a fixed evaluation order; transcendental functions via `libm`. The canonical state hash (`hash::sha256_hex`) is byte-compatible with the original Java engine — numeric widths (`i32`/`i64`) and float rendering (`compat`) are part of that contract.
8. **Numbers live in config:** every gameplay constant comes from `config::BalanceProfile` (`crates/engine/balance/*.json`).

## Concurrency boundary
- All concurrency lives in the *orchestrator* (gathering agent outputs as tokio tasks under a shared per-phase deadline).
- `Resolver::resolve_result(state, &validated_actions, &profile, game_seed, &network)` is **single-threaded and pure**. Do not parallelise resolution. It does not advance `GameState::tick`; the caller does after committing.

## Replay contract
- Persist `(gameSeed, ordered action log per tick)`. Re-running resolution over that log reproduces every tick exactly.
- The event log is append-only, ordered by tick. Seed + DB divergence + event log fully reconstruct any state.

## Testing
- Unit-test the resolver with hand-written action lists and asserted post-states — no LLM needed (`backend/crates/engine/tests/resolve_*.rs`; helpers in the `testkit` feature).
- Ordering test: arrival order of the batch must not matter (`tests/resolve_ordering.rs`); seeded fuzz batches must never panic and must replay hash-identically (`tests/resolve_fuzz.rs`).
- Golden tests: a fixed seed + fixed action log must produce a fixed state hash (`tests/resolve_replay.rs`); `tests/resolver_reference.rs` / `validation_reference.rs` compare against fixtures recorded from the original Java engine (`tests/fixtures/README.md`).
- Gates (from `backend/`): `cargo fmt -p stellar-engine`, `cargo clippy -p stellar-engine --all-targets -- -D warnings`, `cargo test -p stellar-engine`.

## References
- `docs/game-design/03-actions.md` (the action set + resolution order)
- `docs/specs/agent-io-schema.md`, `docs/specs/balance-config.md`, `docs/architecture/04-rust-backend.md`
- Cross-skill: `agent-sovereign`, `llm-agent`.
