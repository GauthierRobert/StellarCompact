# Architecture 03 — Agent Runtime & Tick Orchestration

## 1. The tick loop, concretely

The orchestrator drives ticks in real time. Each tick runs the four phases (Perception → Negotiation → Action → Resolution). Phases that call agents fan out to all Sovereigns concurrently under a **shared deadline** — one tokio task per seat, gathered in a `JoinSet` (`stellar-orchestrator`, `tick::TickOrchestrator::run_tick`).

```
loop每tick:
  perception:  for each faction → build WorldView (from engine state, fog-filtered)
  negotiation: JoinSet + timeout_at → each Seat decides on its view (× negotiation_rounds)
               (collect messages + pending proposals; feed into next views)
  action:      JoinSet + timeout_at → each Seat decides on its view
               (collect + validate action lists)
  resolution:  Resolver::resolve_result(state, batch, profile, gameSeed, network)
               (the resolver mixes the tick into every RNG seed)
               emit public events → push to WS subscribers
```

- **One tokio task per agent call.** A slow Ollama call suspends only its own cheap task. Seats are `async` and must be cancel-safe; they never block a worker thread.
- **Per-phase timeout.** At the shared deadline the remaining tasks are aborted; any seat that timed out, failed or panicked contributes `Hold` for that phase. The galaxy never waits on one brain.
- **Resolution is single-threaded and pure.** The gathered batch is ordered by faction id, then submission order, and resolved in one call on the blocking pool. All concurrency is in the *gathering* of agent outputs; the actual state mutation is one deterministic call. This is what preserves reproducibility.

## 2. The agent contract

A Sovereign is, to the orchestrator, an implementation of a small trait: given a `WorldView`, return `{messages[], actions[]}` (`stellar_orchestrator::Sovereign` for the synchronous bots, wrapped by the async `Seat` trait the tick drives). The production seat is LLM-backed (`LlmSeat`, via the `stellar-agent` crate); the scripted bots (`ScriptedSovereign`, `AggressiveScriptedSovereign` — for testing and for filling empty seats) sit behind the same `Seat` contract.

### Prompt assembly (`stellar-agent`, `prompt::PromptAssembler`)

```
system prompt = persona + goals + hard constraints
              + rules summary (compact)
              + the strict output JSON schema (closed Action set)
              + one worked example
user message  = serialized WorldView (compact, fog-filtered)
```

### Output handling

1. Call the model through the `ChatModel` trait (provider, endpoint and model per tier from config; `chat::ChatModelRegistry`).
2. Parse defensively into the closed `Action` enum (`parse::AgentResponseParser`); the provider's JSON output mode is only a hint, never a trust boundary.
3. **Validate** each action against engine rules (affordability, adjacency, ownership, treaty legality).
4. On validation failure: **one** re-prompt including the specific rejection reason.
5. Still invalid / timed out → that action is dropped (faction may idle).

Steps 1–5 are `validate::ActionValidationLoop::decide`: at most two model calls, never an error, never past the deadline. Details: `.claude/skills/llm-agent`.

The negotiation phase is the same machinery but the schema permits free-text `SendMessage` plus structured proposals.

## 3. WorldView design (keep it small)

The WorldView is the agent's entire perception, so it must be **compact** (token budget) yet sufficient:

- own factions's systems/fleets/stockpiles/tech (full)
- visible neighbours (fog-limited: ownership, rough strength, no hidden state)
- market snapshot at reachable hubs (best bids/asks)
- active treaties involving this faction + public reputation of all factions
- pending offers addressed to this faction
- recent public events (since last tick)
- current victory-condition progress

Fog-of-war filtering happens here, server-side — an agent literally cannot receive another faction's hidden state, so even a prompt-injection-style attempt to "ask" for it has nothing to leak.

## 4. Determinism boundary

- **Inside the engine:** fully deterministic. RNG seeded `gameSeed ⊕ tick ⊕ localSalt`. Fixed resolution order (game-design 03 §"Resolution order").
- **Agent outputs:** non-deterministic (LLMs). But the *recorded* action stream is replayable: given the same seed and the same recorded actions, resolution is identical. So **matches are reproducible from (seed, action log)** even though live agent behaviour is not. This is the basis of replay/spectator/debug (game-design 07 §5).

## 5. Scaling agents across many factions / many galaxies

- Per-galaxy orchestrators are independent; a host runs many concurrently (each running match is an actor task in `stellar-server`). tokio tasks make thousands of in-flight agent calls cheap; a shared semaphore (`agent.max_concurrency`) bounds calls actually in flight against the model backend.
- Tick interval scales with galaxy size: small galaxies tick every few seconds; large persistent galaxies tick on the order of minutes, so a days-long campaign is feasible and agent-call volume stays bounded.
- Agent inference is the real cost centre. The `ChatModel` abstraction lets us route by tier (`SMALL`/`MEDIUM`/`LARGE` → a configured model): local Ollama for free/small play; hosted models for premium/large/tournament play — purely a config/routing choice, no engine impact.

## 6. Failure & resilience

- Agent call error/timeout → treated as `Hold`; logged; faction continues next tick.
- Each tick is committed in one PostgreSQL transaction (state snapshot + action log + events + state hash) before it is published: a tick either fully commits or rolls back; the event log is append-only and ordered by tick. (Without `STELLAR_DATABASE__URL` the server uses an in-memory store behind the same `MatchStore` trait.)
- A paused/crashed galaxy resumes from the last committed tick + event log.
