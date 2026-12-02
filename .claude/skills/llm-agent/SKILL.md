---
name: llm-agent
description: Use when working on the Rust LLM agent runtime (backend/crates/agent, `stellar-agent`) — the provider-neutral ChatModel trait, the Ollama / OpenAI-compatible HTTP providers and tier routing, prompt assembly (persona+goals+constraints+rules+schema), the defensive AgentResponse parser, the validate → single re-prompt → Hold loop, or anything that calls an LLM for a Sovereign. Read BEFORE writing agent-runtime code or wiring it into the orchestrator/server.
---

# LLM Agent Runtime (`stellar-agent`)

`backend/crates/agent` turns a fog-filtered world view into a clean, engine-validated `Vec<Action>` by asking a language model. Depends on `stellar-engine` only — never on the orchestrator, server or persistence.

```
chat      ChatModel trait · OllamaChatModel · OpenAiCompatChatModel · ChatModelRegistry · AgentConfig
prompt    SovereignConfig · PromptAssembler · ActionSchemaCatalog (+ AgentResponse JSON Schema)
parse     AgentResponseParser → ParseResult (the untrusted-text boundary)
validate  ActionValidationLoop::decide → ValidatedDecision · ActionCheck · feedback
testkit   ScriptedChatModel, accept_all, reject_type            (feature "testkit")
```

## Provider neutrality (non-negotiable)
- Every model call goes through `Arc<dyn ChatModel>` obtained from `ChatModelRegistry::model(tier)`. Protocol, endpoint, key and model names come **only** from `AgentConfig`; no vendor or model name in logic, anywhere.
- Only `chat/ollama.rs` and `chat/openai.rs` know a wire format. A new backend = a new `ChatModel` impl + a `ProviderKind` arm in the registry, nothing else.
- Callers pick a `ModelTier` (`SMALL|MEDIUM|LARGE`), never a model. A blank tier falls back to the default tier's model.
- OpenAI-compatible `base_url` includes the version prefix (`…/v1`); `/chat/completions` is appended. Ollama's is the server root; `/api/chat` is appended.

## Calling a model
- `ChatRequest.timeout` is the **total** budget of the call: queueing behind the concurrency limit + HTTP + the retry. `None` = `AgentConfig.request_timeout`.
- One shared semaphore (`max_concurrency`) covers all tiers of a registry — a local Ollama serialises requests. Don't add a second limiter upstream; don't bypass the registry with a bare provider in production (you lose the limit and the `llm_*` metrics).
- The transport retries **once**, jittered, only on connect errors / 429 / 5xx, and only if at least the pause again would remain. Timeouts are never retried. Don't add retries above it — the loop already allows one more call.
- Response bodies are size-bounded (`max_response_bytes`); redirects are not followed.
- `ApiKey` has a redacted `Debug` and no `Display`. Never log prompts, request bodies or keys; `ChatError` messages carry neither.
- `ResponseFormat::JsonObject` is the portable default. `JsonSchema(catalog.response_json_schema().clone())` is opt-in: not every OpenAI-compatible server implements it (a 400 there means a Hold every tick).
- Structured output is a hint that reduces garbage, **never** a trust boundary.

## Prompt assembly
```
system = persona + goals + hard constraints
       + rules summary + UNTRUSTED DATA notice
       + strict output schema (closed Action set, enum vocabularies) + ONE worked example
user   = header, <<<WORLDVIEW_JSON, one line of JSON, WORLDVIEW_JSON>>>
```
- `PromptAssembler::assemble(&SovereignConfig, &impl Serialize)` — the view is any serialisable value (the orchestrator's `WorldView`); this crate must not learn its type.
- Output is byte-deterministic: object keys are sorted by the assembler, independent of struct field order. A golden test pins it (`tests/golden/system-and-user.txt`, re-bless with `BLESS_GOLDEN=1`).
- **Injection hygiene.** The view is the only place other players' text reaches a model. It is written as a single JSON line between the two markers with `<`/`>` escaped, so no inbox text or name can forge a marker or add a line. Never interpolate view fields, names or messages into the system prompt or outside the markers. The real guarantees remain fog filtering (nothing secret in the view) and engine validation.
- Over budget ⇒ `PromptError::BudgetExceeded` (fail fast → that seat Holds). Never truncate the view or the schema.
- `SovereignConfig` is owner-authored but still normalised (trimmed, control chars neutralised, goals/constraints forced to one line, capped). Build it via `from_draft` (lenient) or `try_from_draft` (strict, for a REST 400). Config is never engine state.

## The schema catalog cannot drift
`prompt/catalog.rs` holds the one hand-written table of action variants. Its tests pin it to the real `Action` enum: same variants in engine order, every example deserialises into its variant, `required` flags and "no extra fields" agree with what the engine's serde accepts, and an exhaustive `match` fails to compile when a variant is added. Adding an action = engine first, then a table row. Enum vocabularies shown to the model are read from the engine's `ALL` constants — never copy them.

## Parsing (untrusted text)
- `AgentResponseParser::parse(&str) -> ParseResult` never panics and never returns an error type: `Parsed(AgentResponse)` or `Rejected { code, detail }`.
- Tolerates BOM, a code fence, prose around the object. Exactly one top-level object: none ⇒ `NO_JSON`, a second value or a top-level array ⇒ `AMBIGUOUS` (never pick one).
- Caps (`ParserLimits`): raw bytes, string bytes, nesting depth, number length, `actions[]`/`messages[]` length. Message text over the cap is truncated, not rejected.
- Each action is parsed in isolation. An unknown `type`, or a known type with a bad payload, becomes `Action::Unknown { type_name }` — **never guessed** into another action. A malformed message or top-level shape rejects the whole response.
- Unknown top-level keys (a self-reported `"valid": true`) are dropped unread.
- `Rejected.detail` is for server logs only. It may describe hostile bytes; it must never reach a prompt.

## Validation loop
```rust
loop_.decide(model: &M, prompt: &AssembledPrompt, check: &C, deadline: tokio::time::Instant) -> ValidatedDecision
// M: ChatModel + ?Sized, C: ActionCheck + ?Sized
```
1. Call model → parse → `check.check(&action)` for **every** action (`Action::Unknown` is rejected without asking the check).
2. Anything rejected (whole answer or any action) ⇒ **exactly one** re-prompt: original prompt + corrective notice in the same user turn.
3. The second answer is final: keep its valid actions, drop the rest. Nothing from the first answer is carried over.
4. Empty result = **Hold** (`valid_actions.is_empty()`); no `Hold` action is materialised.

Easy to get wrong:
- **`decide` never fails and never outlives the deadline.** Model error, timeout, garbage ⇒ `DecisionOutcome::Hold(cause)`. Don't make it return `Result`; don't `unwrap` around it.
- **At most two model calls, ever.** The second is either the re-prompt, or — after a possibly-transient model failure (transport, 429/5xx, bad body) — the unchanged prompt. Timeout / cancelled / other 4xx hold immediately.
- **The re-prompt is built only from closed codes and sanitised engine messages** (`validate::feedback`): control chars → spaces, ≤200 chars per message, capped bullet count. The model's own text and the parser's `detail` are never fed back. Rejection messages from an `ActionCheck` must reference only actor-knowable facts.
- **The loop does not know game state.** Validation is injected: `ValidationContext::new(&state, &actor, &profile, &network, stellar_engine::validation::validator::validate)` or any `Fn(&Action) -> ValidationResult`. Keep it that way (testability, no engine coupling).
- **Cancellation-safe.** Dropping the future aborts the HTTP request and frees the permit; the orchestrator may abort a seat's task at the phase deadline. Never spawn a detached task for a model call.
- The returned future is `Send` only if the check is `Sync`.
- Pass the shared phase deadline as `deadline`; set `LoopOptions::attempt_timeout` (e.g. `LoopOptions::from_config`) if a single call should not be allowed to eat the whole phase.
- Messages are returned as parsed (length-capped), not engine-validated.

## Determinism boundary
Nothing in this crate is deterministic game logic and none of it may leak into the engine: wall-clock, jitter and model output live here. Replays use the recorded `valid_actions`, never a re-run of the model.

## Telemetry
`tracing` spans `agent.decide` / `llm.complete`; metrics (names in `stellar_agent::telemetry`): `llm_requests_total{provider,tier,outcome}`, `llm_request_duration_seconds`, `llm_queue_wait_seconds`, `agent_actions_rejected_total{reason}`, `agent_reprompts_total`, `agent_holds_total{cause}`. `ValidatedDecision.telemetry` carries attempts, rejections, latency, token usage and model errors — safe to persist (no raw model text).

## Testing
- Never call a real model in tests. Use `stellar_agent::testkit::ScriptedChatModel` (canned replies / errors / delays / hang; records requests) — enable the `testkit` feature as a dev-dependency.
- Timing tests use `#[tokio::test(start_paused = true)]`.
- Provider tests run against a local axum server on an ephemeral port and assert the exact request JSON (`tests/providers_http.rs`). Changing a wire field means updating those assertions deliberately.
- Gates: `cargo fmt -p stellar-agent`, `cargo clippy -p stellar-agent --all-targets -- -D warnings`, `cargo test -p stellar-agent`.

## References
- `docs/specs/agent-io-schema.md` (schema, rejection reasons, §5/§5a hardening)
- `docs/architecture/03-agent-runtime.md`, `docs/architecture/04-rust-backend.md`
- Cross-skill: `agent-sovereign`, `game-engine-determinism`.
