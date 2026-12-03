# /engine-work — Start work on the rules engine

Before any engine change:
1. Read `.claude/skills/game-engine-determinism` and the relevant `docs/game-design/*`.
2. Confirm: pure crate (`backend/crates/engine` — no I/O, no async), seeded RNG, fixed resolution order, exhaustive `match` over the closed `Action` enum, ordered collections only, validate-before-resolve, numbers from the balance profile.
3. Write/adjust golden tests first (`backend/crates/engine/tests/`); gates: `cd backend && cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`.
4. Delegate to `game-engine-developer`; route balance questions to `game-balance-designer`.
