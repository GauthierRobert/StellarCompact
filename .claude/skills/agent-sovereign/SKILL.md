---
name: agent-sovereign
description: Use when implementing the Sovereign agent contract, the tick orchestration (four phases), WorldView construction, fog-of-war filtering, the per-phase tokio fan-out with shared deadlines, the headless match runner / replay, promotion, or the scripted bots used for testing and empty seats (backend/crates/orchestrator, `stellar-orchestrator`). Read BEFORE touching the orchestrator or the agent interface.
---

# Agent Sovereign & Tick Orchestration (`stellar-orchestrator`)

`backend/crates/orchestrator` sits between the pure engine and the server. Depends on `stellar-engine`, `stellar-galaxy`, `stellar-agent`; never on server or persistence.

```
view       WorldView (wire JSON) · WorldViewBuilder (FOG) · SystemAdjacency · Inbox/InboxLimits
sovereign  trait Sovereign · ScriptedSovereign (+PlanMemory) · AggressiveScriptedSovereign
tick       TickOrchestrator::run_tick · TickContext/TickProperties/TickResult · Seat · ScriptedSeat · LlmSeat
matches    HeadlessMatchRunner · MatchRecord · MatchReplay            (sync, pure)
promotion  PromotionService · SystemAddress                           (sync, pure)
bootstrap  build / build_in · GalaxySize · MatchScene · Bootstrap     (sync, pure)
```
Only `tick` is async. Everything else is synchronous and pure — keep it that way.

## Fog of war (security boundary — default deny)
`WorldViewBuilder::build(&state, &adjacency, &observer, inbox) -> Result<WorldView, ViewError>` is the only place another faction's data can reach an agent, a prompt or a client.
- **Own** systems/fleets: full. **Neighbours**: `systemId, owner, roughStrength, lastSeenTick` only.
- A foreign/neutral system is revealed only by (1) sensor range: it is an owned system, hosts an own fleet, or is **one** lane hop from either (per `SystemAdjacency`; `SystemAdjacency::none()` reveals nothing by lanes), or (2) its owner shares an **ACTIVE ALLIANCE** with the observer (not PROPOSED, not NON_AGGRESSION).
- Planet ids of a system appear only if it is **neutral** and an **idle own fleet is parked** there (so it can be colonised).
- Ledgers: all reputations (public); treaties the observer is party to; offers **addressed to** the observer. `events` is empty.
- Never: other factions' stockpiles, tech, names, planets, buildings, fleets (even adjacent), ship composition, third-party treaties, treaty terms, undirected/others' orders, routes, wars.
- Adding a field? Name the rule that makes it visible, then extend `tests/fog.rs::generated_states_never_leak_another_factions_secrets` (asserts on the serialised JSON text against planted values and an independent oracle). That test must fail if you loosen a rule.
- The inbox is passed in by the caller: always `inbox.for_recipient(&observer)`, never the whole `Inbox`.
- `WorldView` JSON is a client/prompt contract (camelCase, `self`, plus derived `idle` / `neutral` / `colonisable` flags that are written but ignored on read). `tests/jvm_parity.rs` pins it to the original byte shape.

## Sovereign and bots
```rust
trait Sovereign: Send {
    fn faction_id(&self) -> &FactionId;
    fn decide(&mut self, view: &WorldView) -> AgentResponse;   // sync, deterministic for bots
    fn snapshot(&self) -> serde_json::Value;                   // memory; Null = stateless
    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError>;
}
```
- Bots see **only** the `WorldView` — never `GameState`. No RNG, no clock, no `HashMap` iteration.
- `ScriptedSovereign` carries `PlanMemory` (committed colonise target + phase) across ticks; persist `snapshot()` with the match or a resumed match diverges. It must stay idempotent for a repeated identical view (it is called once per phase).
- Bot output is still untrusted: every action goes through `stellar_engine::validation::validator::validate` against authoritative state; invalid ones are dropped silently (`AggressiveScriptedSovereign` relies on this: its same-tick `Attack` is rejected until the war exists).
- The bots are parity-locked to the JVM reference dumps. Changing their policy means regenerating nothing — it means the parity tests no longer apply; do it deliberately.

## The tick
Perception → Negotiation (× `negotiation_rounds`) → Action → Resolution.
```rust
let result = orchestrator.run_tick(&seats, TickContext::new(state, profile, network, adjacency).with_inbox(inbox)).await?;
// next tick: state = result.resolved_state.with_tick(result.tick + 1); inbox = result.outbox
```
1. **One tokio task per seat, one shared deadline per phase** (`JoinSet` + `timeout_at`). At the deadline remaining tasks are aborted. A seat that times out, returns `Err`, or panics **holds** for that phase (`TickResult::holds` says who/phase/cause). The tick never waits on one brain and never fails because of one.
2. **Seats must be cancel-safe and cooperative.** `Seat::decide` is `async`; it may be dropped at any `.await`. Never block a worker thread in a seat (a blocking seat cannot be aborted and stalls the next phase of that seat). Never `tokio::spawn` detached work from a seat.
3. A cancelled seat stays usable: seats live in `SeatHandle` (`Arc<tokio::sync::Mutex<Box<dyn Seat>>>`), the aborted task just drops the guard. Don't replace it with a `std::sync::Mutex` (poisoning) or take the seat out of the handle.
4. **Deterministic batch.** Seats are sorted by faction id; the batch is `(faction id, submission order)`. Completion order and the caller's seat order must never matter. Duplicate seats are an error.
5. **Resolution is one pure call** to `Resolver::resolve_result(state, &batch, &profile, state.game_seed, &network)` on `spawn_blocking`. The seed is the constant game seed (the resolver mixes the tick in). Nothing else mutates state.
6. **Negotiation:** each round's messages are routed (sender order = faction id) and visible to recipients from the next round on and in the action phase. Messages returned in the action phase are discarded; with `negotiation_rounds = 0` nobody negotiates. Free text never has a mechanical effect.
7. **Inbox is bounded** (`InboxLimits`: messages per recipient, UTF-16 units per text) — it is the only channel by which one agent can inflate another's prompt.
8. `TickResult::outbox` (sender-attributed) is next tick's inbox; `TickResult::messages` (no sender) exists only for the legacy contract.
9. Timings come from `TickProperties` (config; humantime strings). No timing constants in code.

## LLM seat
`LlmSeat::new(faction, SovereignConfig, Option<ModelTier>, Arc<ChatModelRegistry>, Arc<PromptAssembler>, Arc<ActionValidationLoop>)`: fog view → prompt → `ActionValidationLoop::decide(.., call.deadline)` → `SeatDecision`.
- Negotiation phases contribute **messages only**, the action phase **actions only**.
- If the action-phase prompt is byte-identical to the one just answered in negotiation, the validated actions of that answer are reused (no second model call). Any change to the view (e.g. a message arrived) asks again; a timed-out/failed negotiation call is never reused. `with_call_reuse(false)` restores one call per phase.
- Provider neutrality: the seat names a tier, never a model or vendor. See `llm-agent`.
- Replays never re-run a model: they use the recorded validated batch.

## Headless matches and replay
- `HeadlessMatchRunner::run(initial, &mut bots, &profile, &network, &adjacency, max_ticks) -> MatchRecord` — per tick: view → decide → validate → resolve → record `(batch, sha256, events)`; stops on `GameStatus::Concluded` (`Outcome::Victory`) or the budget. A concluded state is **not** advanced past its final tick.
- `HeadlessMatchRunner::replay` / `MatchReplay::build` re-resolve the action log and compare every hash; `ReplayError::Diverged { tick, .. }` names the first bad tick. `MatchReplay::seek(tick)` clamps.
- A record replays only with the same initial state, profile and lane network (lane insertion order included).

## Match bootstrap
`bootstrap::build_in(seed, shape, faction_count, &profile, size) -> Bootstrap { state, scene }` lays a match out: homes through the fairness guard (`homePlacement`), neutral systems grown around them, starter fleets, the active-region lane network. It is what the server's match service calls (`stellar-server` only re-exports it) **and** what `tests/balance_sim.rs` plays on — keep it the single construction path, pure and deterministic (the scene is recomputed from the same inputs on load, never persisted). Every gameplay number comes from the profile (`bootstrap.*`: neutrals per faction per size, starter fleets, region slack, bridge travel time); don't add a literal. Changing its output for existing inputs changes every new match: say so, and re-run the heavy balance sweep.

## Promotion
`PromotionService::promote(seed, &SystemId, &owner)` materialises a star's roster from `stellar_galaxy::system::generate`; `demote` drops the row. Always by explicit id (`SystemAddress`: `sys-<unsigned star id>`), never a catalog scan; promote → demote → promote is identical.

## JVM parity (do not break silently)
`tests/fixtures/*.jsonl.gz` are matches recorded from the original Java orchestrator (`regen_java_reference.sh`). `tests/jvm_parity.rs` asserts, tick by tick, equal views, bot decisions, plan memory, validated batches, events and state hashes — headless and through `TickOrchestrator`. `tests/matches.rs` asserts the Rust-built scenarios equal the JVM-built ones. A red parity test means behaviour changed: fix the code, or change behaviour on purpose and say so.

## Telemetry
`tracing` spans `tick` → `phase` → `seat`. Metrics (names in `stellar_orchestrator::telemetry`): `orchestrator_tick_duration_seconds`, phase duration `{phase}`, seat holds `{phase,cause}`, actions submitted, LLM calls reused. Never log views, prompts or message text.

## Testing
- Timing tests: `#[tokio::test(start_paused = true)]` with async test seats that `tokio::time::sleep`; assert exact elapsed time.
- LLM seats: `stellar_agent::testkit::ScriptedChatModel` only.
- Gates (from `backend/`): `cargo fmt -p stellar-orchestrator`, `cargo clippy -p stellar-orchestrator --all-targets -- -D warnings`, `cargo test -p stellar-orchestrator`.

## References
- `docs/architecture/03-agent-runtime.md`, `docs/architecture/04-rust-backend.md`
- `docs/specs/agent-io-schema.md`, `docs/game-design/00-overview.md` (the tick)
- Cross-skill: `llm-agent`, `game-engine-determinism`, `procedural-galaxy`, `realtime-websocket`.
