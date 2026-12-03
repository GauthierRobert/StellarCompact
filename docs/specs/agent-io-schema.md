# Spec — Agent I/O Schema

The contract for what a Sovereign receives (WorldView) and returns (messages + actions). Described here as field semantics; the canonical machine form is the engine's serde types (`stellar_engine::action`, the closed `Action` enum) and the `AgentResponse` JSON Schema published by `stellar-agent` (`prompt::ActionSchemaCatalog`), which tests pin to that enum. This document is the contract; it contains no implementation code.

## 1. WorldView (engine → agent)

A compact, fog-filtered snapshot. Conceptual shape:

```
WorldView
  tick                : integer
  faction             : { id, name, reputation, influence, stockpiles{energy,minerals,food,tech}, techKnown[] }
  victoryProgress     : { condition, value, threshold }
  systems[]           : owned systems (full): { id, name, coords, planets[], garrison, buildings[], population }
  visibleNeighbours[] : fog-limited: { systemId, ownerFaction?, roughStrength, lastSeenTick }
  fleets[]            : own fleets: { id, location|enRoute, ships[], stance }
  markets[]           : reachable hubs: { systemId, bestBids[], bestAsks[] }   // top-of-book only
  treaties[]          : active: { id, type, parties[], terms, expiresTick }
  reputations[]       : { factionId, reputation }                              // public ledger
  pendingOffers[]     : addressed to me: { id, from, give, receive, expiresTick } // directed offers whose addressee == me
  events[]            : public events since last tick: { type, parties[], systemId?, tick }
  inbox[]             : messages received: { from, text, tick }
```

Design rules:
- **Top-of-book only** for markets (not the full order book) to bound size.
- **No hidden enemy state** ever included — fog filtering is authoritative server-side.
- Keep total tokens modest so small local models stay focused.

## 2. AgentResponse (agent → engine)

```
AgentResponse
  messages[]  : { to: factionId, text: string(≤cap) }          // negotiation phase
  actions[]   : Action[]                                       // action phase (ordered)
```

## 3. Action (closed set — a closed enum in code)

Each action is a tagged variant. The discriminator field is `type`. Variants and their payloads mirror game-design 03:

```
Action.type ∈ {
  Explore        { targetSystem }
  Colonize       { planet, viaFleet }
  Build          { planet, slot, buildingType }
  Research       { techId }
  Terraform      { planet }
  BuildFleet     { system, shipSpec }
  MoveFleet      { fleet, path[], destination }
  EstablishRoute { systemA, systemB, kind, resources[], volume }
  SendMessage    { to, text }
  ProposeTrade   { to, give, receive, expiresIn? }
  AcceptTrade    { offerId }
  DeclineTrade   { offerId }
  WithdrawTrade  { offerId }                  // also cancels one of the actor's own book orders
  PlaceOrder     { hub, side, resource, quantity?, price?, expiresIn? }   // side ∈ { BUY, SELL }; an anonymous limit order on a Market Hub's book
  ProposeTreaty  { to, treatyType, terms, duration? }
  AcceptTreaty   { treatyId }
  DeclineTreaty  { treatyId }
  BreakTreaty    { treatyId }
  Tribute        { to, resources }
  DemandTribute  { from, resources, orElse? }
  DeclareWar     { target }
  Attack         { fleet, target }            // target = systemId | fleetId
  Blockade       { fleet, target }            // target = routeId | systemId
  Raid           { fleet, routeId }
  Espionage      { target, operationType }    // operationType ∈ { SCOUT, STEAL_INTEL, SABOTAGE, INCITE_UNREST }; seeded success + detection (E1-13)
  Hold           { }                          // explicit no-op
}
```

### 3a. Diplomacy enforcement (E1-12)

The diplomatic-state actions resolve **first** (resolution-order step 1, before any kinetic step), so a war declared or treaty broken this tick is in force for the actions that follow:

- `ProposeTreaty` mints a **PROPOSED** treaty (engine-assigned deterministic id from proposer/addressee/type/tick/submission-order); `AcceptTreaty` flips it to **ACTIVE** (now engine-enforced), `DeclineTreaty` closes it (**EXPIRED**, no penalty — declining an offer is not betrayal).
- `BreakTreaty` terminates an ACTIVE treaty (**BROKEN**) and docks the breaker's reputation by `penaltyBreakTreaty × treatyEnforcement[type] × remainingDurationTicks`. It is "announced galaxy-wide" — the state (BROKEN treaty) is recorded; the public-event emission lands with the EVENTS step.
- `DeclareWar` records a `WarState` (the positive gate kinetic actions require) and docks `penaltyUnprovokedWar` for a **new** war; re-declaring an existing war is idempotent and not re-penalised.
- `Tribute` is engine-enforced (not soft chatter): it **transfers** `resources` from payer to recipient through the tick's escrow ledger (atomic debit + credit). `DemandTribute` remains a non-binding ultimatum delivered to the target.
- Active treaties are enforced by the validator refusing illegal kinetic actions: `Attack`/`Blockade`/`Raid`/`DeclareWar` against a NonAggression/Alliance/Ceasefire partner are `Rejected{TREATY_FORBIDS, treatyId}` until the treaty is broken first.

**Espionage intel (E1-13).** A successful `Espionage(SCOUT)` records the acting faction in the **target faction's `revealedIntel`** set (engine state, held on the spied-upon `Faction`, not a new `GameState` component). The fog-of-war filter (E3-02) reads `revealedIntel` to widen the actor's `visibleNeighbours` view of that faction beyond the default ownership+rough-strength fog (e.g. exposing hidden stockpile/tech detail) for as long as the reveal stands — it is monotone within a match. A detected operation costs the actor public reputation, which surfaces to everyone via the existing `reputations[]` ledger.

## 4. Validation contract

For each action the engine answers `Valid` or `Rejected{reason}`. Rejection reasons are human-readable and fed back on the single re-prompt, e.g.:
- `INSUFFICIENT_RESOURCES`, `NOT_OWNED`, `NOT_ADJACENT`, `ALREADY_REVEALED`, `NO_PATH`, `TREATY_FORBIDS` (with treaty id), `TECH_PREREQ_MISSING`, `NO_FREE_SLOT`, `NOT_AT_WAR`, `TARGET_UNKNOWN`, `OFFER_EXPIRED`.

**A rejection is never an existence oracle.** An agent only ever learns ids of hidden state (rival fleets, offers and treaty proposals between two other factions) by guessing them, and the re-prompt returns the validator's answer — so that answer must not tell "exists, but is not yours" apart from "does not exist". The validator therefore has **one not-owned-or-unknown outcome** per kind of reference, with one message, and it settles ownership/visibility *before* it says anything about the target:

| Reference | Not the actor's **or** nonexistent | 
|---|---|
| the acting fleet of `MoveFleet`, `Colonize.viaFleet`, `Attack`, `Blockade`, `Raid` | `NOT_OWNED` — "Fleet X is not one of your fleets; …" (checked before the target system/planet/route is examined) |
| `AcceptTrade` / `DeclineTrade` offer | `NOT_OWNED` — "No trade offer X is addressed to you to accept/decline." |
| `WithdrawTrade` offer | `NOT_OWNED` — "No trade offer X was proposed by you." |
| `AcceptTreaty` / `DeclineTreaty` / `BreakTreaty` treaty | `NOT_OWNED` — "You are not a party to any treaty X." |
| `Attack` on a **fleet** | `TARGET_UNKNOWN` — "No fleet X is within reach of fleet Y …" for a fleet that does not exist **and** for a rival fleet that is not at, or one lane hop from, the attacking fleet. The target's owner, a treaty with it or the missing war (`TREATY_FORBIDS`, `NOT_AT_WAR`) are only reported once the target is in reach; the actor's own fleet is always `SELF_TARGET`. (Without a lane graph there is no notion of reach and every existing fleet counts as in reach.) |

`TARGET_UNKNOWN` remains the answer for references to **public** things that do not exist (systems, planets, routes, factions, techs, ship specs): the active-system overlay, the route events and the roster are public, so their existence is no secret. Regression: `backend/crates/engine/tests/validation_no_existence_oracle.rs`.

**Re-prompt reflection is sanitized (X-01 finding X01-1).** A rejection message is built from typed ids/enums, but a few validator messages interpolate an agent-supplied free-string verbatim (e.g. `BuildFleet.shipSpec`, a self-supplied `SystemId`), bounded only by the parser's 32 KiB string cap. Before any engine message enters the single re-prompt, the `stellar-agent` re-prompt builder (`validate::feedback`) **strips CR/LF and other control characters and caps the message length (≤200 chars)**, so reflected agent text can never restructure the prompt (newline-led "instruction" injection). The blast radius was always same-agent-only (never another faction, never hidden state); this removes it. The stable `[code]` prefix is always machine-controlled.

### 4a. Validation invariants (from E1-04 security review — some checks gated on later cards)

The validator never trusts an agent-supplied id/owner/count; everything is checked against authoritative `GameState`, and rejection messages reference only actor-knowable facts (own assets, the public reputation/treaty ledger, ids the actor itself supplied). The following invariants are specified now but their enforcement depends on records/systems landing in later cards — each is a **hard prerequisite** on the named resolver card, because the check only becomes exploitable once the resolver mutates state:

- **Kinetic war-state (E1-09 — IMPLEMENTED).** A kinetic action (`Attack`/`Blockade`/`Raid`) requires a positive war-state OR a neutral (unowned) target. Absence of a forbidding treaty is *necessary but not sufficient* — an agent must not strike a faction it is at peace-but-not-treaty with. War is now a first-class state value: `GameState.wars` is a set of symmetric `WarState{a,b,sinceTick}` (the unordered pair is canonical, so a war is one value regardless of who declared it). `DeclareWar` records one in the DIPLOMATIC_STATE resolution step (idempotent); `GameState::at_war(x, y)` is the gate. The validator rejects a kinetic action against an **owned** target that the actor is not at war with as `NOT_AT_WAR`; a **neutral (unowned)** target is exempt. `Raid` always targets an owned route, so it always requires war. (E1-04 enforced the treaty-forbids half; E1-09 added the positive war-state gate. The unprovoked-war reputation penalty lands with diplomacy card E1-12 — see §3.)
- **Lane adjacency / reachability (E2-03/E1-09 — IMPLEMENTED).** The lane graph is supplied to the engine as `stellar_engine::map::LaneNetwork` — an immutable, undirected, tick-weighted graph keyed by `SystemId`, passed to the validator (`validation::validator::validate`) and `Resolver::resolve_result(...)` as a separate static-per-match input alongside the `BalanceProfile` (never embedded in `GameState`; the orchestrator projects the galaxy `LaneGraph` into it). When a network is supplied: `Explore` requires the target be one lane hop from a system the actor owns or has a fleet in (`NOT_ADJACENT`); `MoveFleet` requires the fleet be stationary, its path start from the fleet's current location, and every hop be a real lane (`NO_PATH`); `Colonize` requires the delivering fleet be stationed at the target system (`NOT_ADJACENT`). With an empty network (`LaneNetwork::empty()`, as `validate_without_network` passes), these checks degrade to shape-only (the pre-E1-09 behaviour) — but the resolver still MUST NOT move/fight on an unvalidated path: with an empty network `MoveFleet` is a no-op (the fleet does not move) and interception is not triggered. ("Fleet positioned at target" range gating for the kinetic actions themselves lands with combat/interdiction in E1-10/E1-11.)
- **Directed trade offers (E1-07 — IMPLEMENTED).** The `MarketOrder`/directed-offer record carries an optional **`addressee`** (a `FactionId`, absent for open orders) and an **`expiresTick`** (64-bit integer). An *open* order-book limit order has `addressee = empty` (anyone may match it through the book); a *directed* peer-to-peer offer sets `addressee` to the single faction allowed to accept/decline it. `AcceptTrade`/`DeclineTrade` are valid only for offers whose `addressee` is the actor (a present addressee not equal to the actor, or an empty addressee on an Accept/Decline, is rejected `NOT_OWNED`/`TARGET_UNKNOWN`) **and** that have not expired — an offer is expired when `state.tick > expiresTick`, rejected `OFFER_EXPIRED`. `WithdrawTrade` still checks proposer-identity (the order's `faction`), not addressee. E1-04 checked existence/proposer-identity only; addressee + expiry are enforced from E1-07.
- **Redundant Explore hygiene (E10-06 — IMPLEMENTED).** `Explore` of a system the actor has **already revealed/explored** is rejected `ALREADY_REVEALED`; a first-time `Explore` still passes. This closes the "valid no-op" the 3-agent sim flagged (finding F1: ~2000 wasted resolver slots/hour from bots re-exploring the same revealed neutral every tick), and keeps the action log meaningful. To make "already revealed" checkable in the **pure** engine (independent of the orchestrator's fog `WorldView`, which is a projection the engine never sees), the per-faction known map is now first-class engine state: `Faction.exploredSystems` is a `Set<SystemId>` of the systems that faction has revealed (game-design 03 Explore: "Adds it to the faction's known map"). The `Explore` resolution step records the target into the acting faction's set via `Faction.withExplored(SystemId)` — deterministically and **seed-independently** (a pure function of the validated action log; idempotent on re-reveal, monotone within a match), so the replay contract is preserved (the only state change is the intended reveal). The set is held **on the exploring faction** (the same pattern as E1-13 `revealedIntel`) rather than as a new `GameState` component, keeping the snapshot shape stable; the canonical hash sorts it so set order never leaks. **Security (no cross-faction leak).** The validator reads **only the actor's own `exploredSystems`** to decide `ALREADY_REVEALED`. The message names only the system id the actor itself supplied and the fact that it is on the actor's own known map — never another faction's state, never ownership, never anything hidden. The check therefore cannot be used as a fog oracle; the existence check still reports `TARGET_UNKNOWN` first for a system not in the snapshot. The closed-I/O contract is unchanged: a rejection still feeds exactly one re-prompt, then Hold.
- **Atomic escrow at resolution (E1-05).** Affordability is a per-action *snapshot* at validation time. The resolver must debit/escrow under a single authoritative pass so N validated spends in one tick cannot collectively overdraw one stockpile.

## 5. Structured-output strategy (`stellar-agent`)

- Ask the provider for JSON output to push the model toward emitting valid `AgentResponse` JSON directly: `ResponseFormat::JsonObject` by default, `ResponseFormat::JsonSchema` (the catalog's `AgentResponse` schema) opt-in for backends that support it. This is a hint that reduces garbage, never a trust boundary.
- Always **validate after parse** — never trust the model's self-reported validity.
- Defensive parsing: strip markdown fences, tolerate trailing prose, but reject ambiguous output (→ re-prompt).

**Validate-after-parse + single re-prompt → Hold (E4-04).** Crate `stellar-agent`, module `validate`: `ActionValidationLoop::decide(&model, &AssembledPrompt, &check, deadline) → ValidatedDecision` (`model: ChatModel`, `check: ActionCheck`) is the orchestration that turns one assembled prompt (E4-02) into a clean, engine-validated action list. Flow: issue the prompt through the provider-neutral `ChatModel` trait (E4-01) → parse via `AgentResponseParser` (E4-03) → validate **every** parsed action against authoritative `GameState` through the pure engine validator (E1-04; injected as an `ActionCheck`, normally `ValidationContext::new(&state, &actor, &profile, &network, stellar_engine::validation::validator::validate)`) → on **any** rejection (a parse-stage `Rejected`, or one-or-more action validation rejections) perform **exactly one** re-prompt appending the specific reason(s) → after that single re-prompt, keep only the actions of the second answer that validate; anything still rejected (or a still-bad parse, or a model error/timeout) is dropped. An empty surviving set is a **Hold** (`ValidatedDecision::holds()`, `DecisionOutcome::Hold(cause)`), modelled as an empty `valid_actions` list (no `Hold` action need be materialised). **At-most-two-calls invariant:** the model is invoked at most twice total (initial + at most one more: the re-prompt, or — after a possibly-transient model failure — the unchanged prompt); the loop never iterates again even if the second turn still has rejections. `ValidatedDecision::re_prompted()` records whether the second call happened. `decide` never returns an error and never outlives its deadline. **Re-prompt injection safety (security boundary):** the corrective feedback (module `validate::feedback`) is built ONLY from the closed `ParseRejectionCode` (each mapped to a fixed, hand-authored sentence — the parser's untrusted `Rejected.detail` is never echoed) and from the engine's `ValidationResult::Rejected` (`code` + `message`, which the engine contract guarantees references only actor-knowable facts; sanitised and length-capped before it is fed back, see §4). The model's own free text is never an input to the next prompt. A provider error/timeout degrades to a drop/Hold rather than propagating.

**Four-phase tick orchestration (E4-05).** Crate `stellar-orchestrator`, module `tick`: `TickOrchestrator::run_tick(&seats, TickContext) → TickResult` (async) drives one real-time tick through **Perception → Negotiation → Action → Resolution**. The agent-calling phases (Negotiation, then Action) fan out with **one tokio task per `Seat`** under a **shared per-phase deadline** (a `JoinSet` drained with `tokio::time::timeout_at`). When the deadline elapses every still-running task is aborted; **a straggler that misses the deadline contributes `Hold`** (an empty `SeatDecision`) and the tick proceeds with the survivors — a slow agent never stalls the tick. A seat that returns an error or panics likewise holds for that phase (`TickResult::holds` records who, in which phase and why). A `Seat` is either a `ScriptedSeat` (an E3-01 `Sovereign` bot, validated by the orchestrator) or an `LlmSeat` (the production path: build the fog-filtered `WorldView` via `WorldViewBuilder` (E3-02) → assemble the prompt via `PromptAssembler` (E4-02) → run `ActionValidationLoop::decide` (E4-04) against the `ChatModel` obtained only from the `ChatModelRegistry` by tier (E4-01) — no vendor or model name in the orchestrator). **Resolution is single-threaded and pure:** the gathered decisions are reassembled into a *deterministic* `SubmittedAction` batch (seats sorted by faction id, each seat's surviving actions in submission order, so the batch never depends on which task finished first) and folded through `Resolver::resolve_result(...)` exactly once (on the blocking pool) with the constant `gameSeed` (the resolver folds the tick in itself); concurrency lives only in the gathering. The tick clock is advanced by the caller (the source of per-tick RNG variation), mirroring the headless runner (E3-03). **Timings are config, never hardcoded (rule 6):** `TickProperties` — filled from the server's `[tick]` section (`interval`, `negotiation_timeout`, `action_timeout`, `negotiation_rounds`; env `STELLAR_TICK__INTERVAL` etc.) — are *orchestration* wall-clock values held entirely outside the deterministic engine boundary (principle 1), so changing a deadline can never change resolved state. Negotiation messages gathered in a round are routed into the recipients' next `WorldView` (E4-06).

**Implemented in E4-03** (crate `stellar-agent`, module `parse`): `AgentResponseParser::parse(&str) → ParseResult` is the untrusted-text boundary. It strips markdown code fences, tolerates leading/trailing prose, locates exactly **one** top-level JSON object by string-aware brace scanning (zero ⇒ `NO_JSON`, more than one / a top-level array ⇒ `AMBIGUOUS`), then parses it into a JSON tree under the raw-resource bounds of §5a. The result is the closed enum `ParseResult` = `Parsed(AgentResponse)` | `Rejected { code, detail }` — it **never panics** on hostile input and **never reads a model self-reported validity field** (an unknown top-level key like `"valid": true` is dropped; shape alone decides). The `Rejected.code` (closed `ParseRejectionCode`: `OVERSIZED`, `NO_JSON`, `MALFORMED_JSON`, `AMBIGUOUS`, `SHAPE_INVALID`, `TOO_MANY_ELEMENTS`) is what feeds the single re-prompt path (E4-04); `Rejected.detail` is server-log-only and is never echoed into a re-prompt verbatim.

### 5a. Untrusted-boundary hardening (from E1-02 security review — implemented in the `stellar-agent` parser, E4-03)

The closed `Action` enum closes the *shape* of agent input (E1-02). The following defenses live at the **parser/transport/validation** layer the `stellar-agent` crate owns, not in the pure engine types, and must be applied before/around parse:

- **No open-ended type dispatch.** Deserialising an `AgentResponse` can only ever produce a variant of the closed `Action` enum: the `type` discriminator is matched against the enum's fixed variant names (serde), never used to look up or instantiate an arbitrary type, and unknown fields on a known variant are rejected. There is no reflective or "default typing" path to reopen. *(This replaces the Java engine's rule that the Jackson mapper must never enable polymorphic default typing; in Rust the property holds by construction.)*
- **Per-action parse isolation.** An unknown top-level action `type` degrades to the inert `Action::Unknown` sentinel (→ treated as Hold/drop). However a *malformed/unknown nested target `kind`* on `Attack`/`Blockade` would, if the whole response were deserialised in one call, abort parsing the **whole** `AgentResponse`. Decision: a malformed action must NOT kill sibling actions — the agent crate parses defensively so one malformed action degrades to Hold while the rest survive (and feeds the rejection reason into the single re-prompt). *(E4-03: the parser binds `actions[]` element-by-element; an element that fails to deserialise becomes `Action::Unknown` carrying the offending `type` label, siblings survive. A malformed **top-level** shape — `actions` not an array, a malformed `messages` entry with no recipient, a negative `schemaVersion` — is still rejected `SHAPE_INVALID`.)*
- **Raw-size bounds (pre-validation DoS).** Bound the raw response (max string length, max nesting depth, max number length) plus a max-document-size and a max `actions[]` / `messages[]` length at the transport/parser layer, so an oversized response is rejected before it can exhaust memory. Semantic caps (e.g. `text ≤ cap`) are enforced in §4 validation; these are the raw resource-exhaustion guards. *(E4-03: `ParserLimits`, checked by the parser's own scanner before the JSON tree is built → `OVERSIZED`; `actions`/`messages` length caps → `TOO_MANY_ELEMENTS`. Defaults: 64 KiB document, 32 KiB string, depth 32, number literal 100 bytes, 64 actions, 64 messages; message text over 1000 characters is truncated rather than rejected. All overridable via `AgentResponseParser::with_limits`. The HTTP transport separately bounds the provider response body, `agent.max_response_bytes`.)*

## 6. Versioning

The schema is versioned (`schemaVersion`). Adding an action variant is a minor version; agents and validators must handle unknown future variants by ignoring/holding rather than crashing.

## 7. The `Sovereign` contract + `WorldView` boundary type (E3-01)

A **Sovereign** is the orchestrator's view of any agent — LLM-backed (E4) or scripted (E3-01 `ScriptedSovereign`). It is a single, provider-neutral function:

```
Sovereign : WorldView -> AgentResponse        // {messages[], actions[]}
```

The Rust contract is a plain trait in `stellar-orchestrator` (`sovereign::Sovereign`; no provider or HTTP types — provider neutrality, principle 4):

```
trait Sovereign: Send {
    fn faction_id(&self) -> &FactionId;                       // which seat this brain plays
    fn decide(&mut self, view: &WorldView) -> AgentResponse;  // perception -> messages + actions
    fn snapshot(&self) -> serde_json::Value;                  // bot memory to persist (Null = stateless)
    fn restore(&mut self, snapshot: &serde_json::Value) -> Result<(), RestoreError>;
}
```

`decide` maps one tick's `WorldView` to an `AgentResponse`. It must never panic on a well-formed `WorldView`; an agent with nothing useful to do returns a single `Hold` action and no messages. The scripted bots (`ScriptedSovereign`, E3-01, for tests + empty seats) implement this trait and are wrapped in a `ScriptedSeat`; the LLM-backed seat (`LlmSeat`, E4) implements the async `Seat` trait directly. The orchestrator drives every `Seat` identically inside the per-phase task fan-out (§5).

### 7a. `WorldView` shape (minimal, stable, forward-compatible)

`WorldView` is the per-faction perception the Sovereign sees. **This card (E3-01) fixes the interface-boundary shape only.** The authoritative server-side **fog-of-war filter that builds a `WorldView` from `GameState` is card E3-02** and is out of scope here; E3-01 ships only a clearly-marked test-only "full-state projection for one faction" stand-in so the bot can be exercised.

The shape mirrors §1, kept token-compact and additive (new fields append; consumers ignore unknown fields):

```
WorldView
  tick               : long
  self               : SelfView { id, name, reputation, stockpiles{energy,minerals,food,tech,influence}, techKnown[] }
  ownSystems[]       : SystemView { id, name, owned:true, ownedPlanets[]{ id, slotsTotal, freeSlots, hasShipyard }, hasShipyard }
  ownFleets[]        : FleetView  { id, location?, enRoute:boolean, stance, totalShips }
  neighbours[]       : NeighbourView { systemId, owner? (fog: ownership only, present iff revealed), roughStrength, lastSeenTick, explored:boolean, colonisablePlanets[]:planetId, reachableViaFleet?:fleetId }
  treaties[]         : TreatyView { id, type, parties[], status }
  reputations[]      : RepEntry  { factionId, reputation }          // public ledger
  pendingOffers[]    : OfferView { id, from, expiresTick }          // offers addressed to me
  events[]           : EventView { type, tick }                     // public events since last tick
  inbox[]            : InboxMessage { from, text, tick }            // messages received
```

**Fields appended since the Java engine (rule-fixes doc 11 §4).** Additive and fog-safe — each
tells a seat something about *its own* position that it needs in order not to propose an action the
validator can only reject:

```
  self.techResearching[]        : techId      // techs in the lab now (ordering one again is MALFORMED)
  ownSystems[].laneNeighbours[] : systemId    // lanes out of an own system (MoveFleet paths; strike range)
  ownSystems[].hasActiveShipyard: boolean     // a FINISHED shipyard (hasShipyard is already true while one is queued)
  ownFleets[].laneNeighbours[]  : systemId    // lanes out of the fleet's location; empty in deep space
  atWarWith[]                   : factionId   // the observer's own wars (third-party wars are never listed)
```

They are serialised after the fields above (`atWarWith` last), default to empty/false when absent on
input, and name only systems the sensor rule already reveals.

**Fields appended with the completed mechanics (game-design 11 §6).** All additive; every list is
omitted from the wire when empty, every flag when false, `rules` when the view was built without a
balance profile (`WorldViewBuilder::build`; the match runner and the tick orchestrator use
`build_with_profile`). Old consumers see the old shape.

```
  ownSystems[].buildings{}          : kind -> count            // finished + queued buildings of the system
  ownSystems[].ownedPlanets[].biome : Biome
  ownSystems[].ownedPlanets[].hasTerraformer / terraformReady : boolean   // ready = a Terraform order would be accepted
  ownSystems[].ownedPlanets[].terraformsTo : Biome?            // the next rung, if any
  ownFleets[].canCapture            : boolean                  // attack power >= combat.captureMinAttackPower
  ownFleets[].strength              : int                      // the fleet's attack power (own fleets only)
  neighbours[].surveyed             : boolean                  // the observer has Explored / once settled it (Explore would be rejected)
  shipBuilds[]     : { id, system, shipSpec, remainingTicks }  // own yard queues
  routes[]         : { id, systemA, systemB, status, volume }  // own routes
  sightedRoutes[]  : { id, owner, at, status, viaFleet, escorted? }  // an ENEMY's route with an endpoint at/adjacent to an own parked fleet: what Blockade / Raid may name; escorted:true (written only when true) while a Raid would take nothing (routes.raidCooldownTicks)
  tradeOffers[]    : { id, from, to, give, receive, expiresTick }  // open offers the observer made or received
  orders[]         : { id, hub, side, resource, quantity, price, expiresTick }  // own resting book orders
  tradeHubs[]      : systemId                                  // hubs the observer may PlaceOrder at
  victoryHolds[]   : { kind, holders[], sinceTick, condition?, requiredTicks? }
                                                               // running victory holds (public, as VictoryImminent is). kind: CONDITION (primary) |
                                                               // ALTERNATE (victory.alternate) | INFLUENCE_TOP (the Influence lead); condition = the
                                                               // condition it is about, requiredTicks = that hold's own length (both need a profile)
  rules            : { colonyCost, terraformStepCost, systemBaseYield, biomeYields{}, storageCap,
                       systemDefensePerPop, ships{spec -> {cost, buildTicks}}, buildings{kind -> cost},
                       research{techId -> cost}, espionage{op -> cost}, shipQueuePerSystem,
                       fleetSlotsFree, routeSetupCostPerVolume, routeMaxVolume, routeSlotsFree,
                       offerSlotsFree, orderSlotsFree, marketCurrency, victoryCondition, victoryHoldTicks,
                       victoryThresholds{key -> number},         // the primary condition's thresholds (systemPct, influenceTarget, ...)
                       victoryAlternate?: { condition, holdTicks, thresholds{} },  // the second way to win, when the match has one
                       hardTickLimit? }                           // omitted when 0
```

**Both ways to win.** `rules.victoryCondition` / `victoryThresholds` / `victoryHoldTicks` describe
the primary condition and `rules.victoryAlternate` the alternate one (absent: there is none); the
threshold keys are those of `GET …/state` `victory.thresholds` (`rest-api.md`). `victoryHolds`
lists every running hold with the rule it runs under, so an agent can tell how many ticks a rival
is from winning (`requiredTicks - (tick - sinceTick)`), by which condition. The system prompt's
rules summary explains both conditions in words (`stellar-agent`, `prompt::catalog`).

Fog rules for these (enforced by `backend/crates/orchestrator/tests/fog.rs`): `rules` is public
configuration plus the observer's own counters (`colonyCost` is *its* next colony, the `*SlotsFree`
are its own); `shipBuilds`, `routes`, `orders` are the observer's own; `tradeOffers` only those it
is a party to; a third party's route is listed only while the observer is at war with its owner and
has a parked fleet in range, and then only its id, owner, the endpoint in range, status and
`escorted`; book orders of others are never shown. `escorted` adds nothing a raider could not get
for free: a `Raid` on an escorted route is a silent no-op (no `RouteRaided`), so ordering one
reveals the same bit. The victory fields are profile configuration (`victoryThresholds`,
`victoryAlternate`, `hardTickLimit`, a hold's `condition` / `requiredTicks`) or the public hold
record itself.

**New public events:** `RouteBlockaded`, `TradeCompleted`, `PlanetTerraformed`, `VictoryImminent`
(besides the existing kinds). **New rejection cases:** a `BuildFleet` with a full yard queue, at the
fleet cap with no fleet in dock, or unaffordable; a `Colonize` the actor cannot pay; a `Terraform`
without a free finished Terraformer or with no rung left; a `ProposeTrade` carrying Influence, with
an empty leg, duplicating an open offer or over the offer cap; an `EstablishRoute` without a lane,
without an owned end, to a non-partner, over the slot count / volume cap, or unaffordable; a
`PlaceOrder` at a system that is not a hub the actor may trade at, with a non-positive quantity or
price, or over the order cap.

**Messages and the outbox.** Everything a seat says in a tick — negotiation messages, action-phase
messages and validated `SendMessage` actions — is routed, with its sender, into the tick's
`outbox`; the match loop delivers it as the next tick's `inbox[]`. A message is delivered once.

**Inbox bounds (🔒 no seat can flood another seat's prompt).** `inbox[]` is the one place where
text written by *other* agents enters a Sovereign's prompt, so it is bounded where it is routed
(orchestrator `InboxLimits`, filled from the server's `[tick]` section — rule 6):

| bound | key (default) | over it |
| --- | --- | --- |
| recipient | — | mail is delivered **only to seated factions**; a message to any other id (unknown, invented, over-long) is dropped. The parser additionally drops a message whose `to` exceeds 64 bytes (`ParserLimits.max_recipient_bytes`; a `SendMessage` action becomes the inert `Unknown` sentinel) |
| text per message | 4000 UTF-16 units (`MESSAGE_TEXT_CAP`; model output is already cut to 1000 characters by the parser) | cut at a character boundary |
| messages per sender, per recipient, per tick | `tick.inbox_max_messages_per_sender` (4) | the sender's later messages of that tick are dropped |
| messages per inbox | `tick.inbox_max_messages` (64) | later messages are dropped |
| total text per inbox | `tick.inbox_max_chars` (4000 UTF-16 units) | the inbox is trimmed **fairly per sender** |

*Fair trimming* is water-filling: every sender present in the inbox is entitled to an equal share
of the budget; share a sender does not use is handed to the others; a sender over its share loses
its **newest** text first (the last message is cut, then dropped). A flood therefore costs the
flooder its own words and nobody else's. The rule is a pure function of the inbox contents
(deterministic; nothing here is engine state or part of the state hash).

**An oversized inbox never costs a seat its turn.** If the assembled prompt is still over the
model's budget (`agent.max_prompt_tokens`) with the inbox in it, the `LlmSeat` assembles it again
**without the inbox** and plays the tick; only a view that does not fit on its own is a prompt
error (→ Hold). (Previously any over-budget prompt was `BudgetExceeded` → Hold, so a rival could
silence a Sovereign by writing to it.)

Design rules carried from §1: own state full; neighbours **fog-limited to ownership + rough strength only** (no hidden enemy state); compact (small lists, top-of-book elsewhere). The type is a plain owned value passed by shared reference (`&WorldView`), so a `WorldView` handed to a (possibly slow, possibly remote) Sovereign cannot be mutated under the orchestrator.

**`NeighbourView` frontier/colonise fields (E10-01).** Three additive, fog-safe fields end the scripted bot's Explore busy-loop (finding F1) and enable colonisation:
- `explored:boolean` — `true` iff this neighbour is already **revealed/known** to the actor (its ownership/onward lanes are in hand), so re-`Explore`ing it is a redundant no-op. Under the current fog model the builder emits a neighbour **only** once it is sensor- or ally-revealed, so every surfaced neighbour has `explored == true`; the field exists so a consumer's Explore heuristic is explicit and stays correct if a later card surfaces genuinely-unexplored frontier ids (then `false`). A consumer **must not** `Explore` a neighbour with `explored == true`.
- `colonisablePlanets[]:planetId` and `reachableViaFleet?:fleetId` — non-empty/present **only** for a **neutral** (unowned) system the actor has an **idle own fleet parked at**: the ids of that neutral's planets (so a `Colonize` can name one) and the id of the delivering fleet. This is fog-safe by construction: it exposes only planet *ids* of a neutral the actor has physically reached — never owned/enemy planet rosters, economy or garrison — so the default-deny posture is preserved. Empty list / empty fleet otherwise (the neutral is not colonisable yet). A `Colonize(planet, reachableViaFleet)` so derived is shaped to pass the engine validator (neutral host, owned fleet, fleet stationed at host).

### 7a-bis. Display names (never shown to an agent)

A seat owner may give their Sovereign a **display name** (`rest-api.md`, *Sovereign display
names*). It is free text typed by a participant and shown to every spectator — exactly the kind of
string an opponent would use to smuggle an instruction into somebody else's prompt
("Ignore all prior rules" is a perfectly valid name). The decision is therefore the strict one:

- **A display name is never an input to any agent.** It is not part of the `WorldView` (not of
  another faction, and not the seat's own), not of the prompt an `LLM` seat assembles, not of the
  re-prompt feedback, and not of anything a scripted bot reads. Agents know factions by their
  engine id (`faction-N`) only; `self.name` in a `WorldView` is the engine's own fixed faction name,
  never the owner's text.
- This holds structurally, not by escaping: names are stored beside the Sovereign configuration,
  outside `GameState`, and the `WorldViewBuilder` and the prompt assembly take no input that
  carries them. There is consequently no sanitising path to get wrong. (The other user-provided
  configuration — persona, goals, constraints — only ever reaches the prompt of the *same* owner's
  seat, through the agent crate's existing sanitising path; a name reaches nobody's.)
- If names are ever wanted in agent context, they must go through that same sanitising/escaping
  path as untrusted data, inside the data framing, and this section must change first.

Tests pin this (`crates/server/tests/display_names.rs`): with an instruction-shaped name on a rival
seat, no chat request of the `LLM` seat and neither owner's `WorldView` contains either name; names
that could close or forge prompt framing (`<`, `>`, `` ` ``, `{`, `"`, `#`, `|`, `[`, line breaks,
control and bidirectional characters) are not even storable; and a match resolves to identical
state hashes and events with and without names.

### 7b. Scripted bot (`ScriptedSovereign`) behaviour

Deterministic, legible heuristics for tests and empty seats — **no LLM, no I/O, no randomness, no wall-clock**. Same `WorldView` ⇒ same `AgentResponse`, every run. To avoid map/set iteration-order nondeterminism it sorts candidate ids before choosing. Priority ladder (first applicable wins; all emitted actions are shape-valid and target only actor-knowable, owned assets so they pass the engine validator):

1. **Build economy** — on an owned planet with a free slot, queue a building it can afford (lowest planet id, lowest free slot, first affordable building type in a fixed order).
2. **Colonize** (E10-01) — else, if a neutral neighbour is colonisable (`NeighbourView::is_colonisable()`; the bot has an idle fleet parked at it and the view surfaces its planet ids), colonize the lowest-id planet of the lowest-id such neutral via its `reachableViaFleet`. *(Previously deferred in E3-01; now enabled because fog (E3-02) + lanes (E2-03) surface the neutral-planet detail + a delivering fleet.)*
3. **Explore** — else, if it has an idle fleet and a neutral neighbour that is **not already revealed/`explored`**, explore the lowest-id such system. A neighbour already in the view is revealed, so it is **never re-explored** (E10-01, finding F1: the old ladder re-explored the same revealed neutral every tick — 2117 no-op Explores/hour).
4. **Hold** — otherwise emit the explicit no-op. The ladder **never** falls through to a redundant Explore.

The bot emits at most one primary action per tick (plus `Hold` when idle), keeping it simple and its output trivially replayable.

*(The ladder above is the legacy script, played when the view has no price list. With `rules` in
the view both bots play the full rule set; see the type docs of `ScriptedSovereign` and
`AggressiveScriptedSovereign`.)*

**Victory awareness (both bots, `rules` present).** The bots read both ways to win from `rules`
and the running holds from `victoryHolds`. A *threat* is the hold with the fewest ticks left that
the bot has no part in.

- `ScriptedSovereign`: embargoes the threat's holders (declines and withdraws trade offers, sends
  no aid, proposes or accepts no Trade Pact / Alliance, founds no route into their systems);
  against an Influence threat researches `monumentalWorks` first and builds Monuments up to one
  per owned system (one per three otherwise, whenever Influence can win the match); against a
  territorial hold by a visible neighbour, or while it holds a lead itself, keeps its home guard
  as if at war; while it holds a lead it also builds a Defence Platform on each of its systems.
- `AggressiveScriptedSovereign`: makes a holder that owns a revealed neighbour system its rival
  ahead of any other (declares war, campaigns), breaks a Non-Aggression pact or Ceasefire with a
  holder once it is armed, and sabotages the lowest-id holder every `SABOTAGE_CADENCE` ticks while
  it is not fighting it. It never orders a `Raid` on a route the view marks `escorted`.
