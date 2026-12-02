# Game Design 11 — Rule fixes since the Java engine

The backend was ported from Java to Rust with byte-exact parity (git tag `java-parity`). That port
reproduced the Java engine faithfully — including its bugs. This document lists every place where
the Rust engine and orchestrator now **deliberately differ** from the Java engine, why, and what was
left alone. Each fix has a test that failed on the parity code; the test names are given so the
behaviour can be found from here.

Nothing here adds a mechanic. Each entry either makes the engine do what documents 01–08 already
say, or closes a hole (a resource created from nothing, a milestone announced every tick, state that
grows without bound, an action that works from across the map).

Determinism is unchanged: every pick is by ascending id, every random draw is seeded from
`gameSeed ⊕ tick ⊕ salt`, and a match still replays to identical state hashes.

## 1. Validation (what an agent may submit)

Tests: `backend/crates/engine/tests/validation_hardening.rs`, `resolve_rule_fixes.rs`.

| Rule | Java engine | Now |
|---|---|---|
| **Numbers are untrusted.** Every amount in `ProposeTrade`, `Tribute`, `DemandTribute`, `EstablishRoute.volume` | negative, `NaN` and `±∞` accepted (a negative tribute pulled resources from the recipient) | must be finite and `>= 0` → `MALFORMED` |
| `ProposeTrade.expiresIn`, `ProposeTreaty.duration` | zero / negative accepted | must be `> 0` when given → `MALFORMED` |
| `ProposeTreaty.terms`, `DemandTribute.orElse` | unbounded | at most 32 terms; text capped like a message → `MALFORMED` |
| `AcceptTrade` / `DeclineTrade` / `WithdrawTrade` | any offer id that existed | the offer must be open and not past its expiry → `OFFER_EXPIRED` |
| `ProposeTreaty` | any number of identical proposals | one proposed-or-active treaty per type per pair → `MALFORMED` |
| `AcceptTreaty` | the proposer could accept its own proposal | only the addressee can → `NOT_OWNED`; a second active treaty of the same type between the pair → `MALFORMED` |
| `Research` | a tech already in `techProgress` but absent from the profile's cost table was accepted; so was a tech already being researched | unpriced → `TARGET_UNKNOWN`; already researching → `MALFORMED` |
| `Colonize` | accepted on a system the actor already owned, re-announcing `ColonyFounded` every tick | own system → `MALFORMED` |
| `Explore` adjacency | a fleet in mid-lane counted as standing at its lane origin | only parked fleets (and owned systems) give adjacency |
| `Build.slot` | negative slot reached the resolver | `< 0` → `MALFORMED` |
| `BuildFleet.shipSpec` | any string | must be a spec the combat profile rates → `TARGET_UNKNOWN` |
| `MoveFleet` | unbounded path length; unaffordable journeys accepted and silently unpaid | path at most `2 × active systems` hops → `NO_PATH`; the whole journey's Energy must be affordable → `INSUFFICIENT_RESOURCES` |
| `EstablishRoute.resources` | duplicates accepted | no duplicates → `MALFORMED` |
| `DeclareWar` | re-declaring an existing war accepted every tick | already at war → `NOT_AT_PEACE` |
| `Espionage` | unaffordable operations ran for free; `SCOUT` of an already revealed faction accepted | cost must be affordable → `INSUFFICIENT_RESOURCES`; nothing left to reveal → `ALREADY_REVEALED` |
| **Strike range** — `Attack`, `Blockade`, `Raid` (03 §C: "fleet in range", "fleet positioned on the route/system") | no range check at all: a parked fleet could assault and capture any system on the map without moving | with a lane graph, the fleet must be **parked at the target or one lane hop from it** (for a route: either endpoint) → `NOT_ADJACENT`. A fleet under way is in range of nothing. Checked last, so `SELF_TARGET` / `TREATY_FORBIDS` / `NOT_AT_WAR` keep precedence. Without a lane graph range is not modelled (the convention `MoveFleet` paths already follow) |

The resolver re-applies the range rule at the step the action resolves in: the fleet may have
launched or been destroyed since validation.

**Deterministic picks.** Where a rule has to choose one of several candidates (the host system of a
planet id, the fleet that delivers a colony, the first matching treaty), it takes the first in
ascending id order. This was already the behaviour; it is now stated in the validator's module
documentation.

## 2. Resolution (what the engine does)

Tests: `backend/crates/engine/tests/resolve_rule_fixes.rs`, `resolve_fuzz.rs`.

### 2.1 Resources are conserved

All spending goes through the tick's `SpendLedger`. The Java ledger let several actions of one tick
each "afford" the same stockpile, then floored the settlement at zero — the difference was created
from nothing.

- **Checked spends.** A build, a research order, a fleet launch and an espionage cost are escrowed
  only if the faction can still afford them *after everything already committed this tick*;
  otherwise the action does not happen (no building queued, no fleet launched, no operation run).
- **Transfers are zero-sum.** Tribute moves all of the amount or nothing. Espionage loot
  (`STEAL_INTEL`) and a raid's haul move from the victim to the actor through the ledger, capped at
  what the victim still has uncommitted — the Java engine credited the thief and debited the victim
  separately, so loot could exceed the victim's stock, and stolen resources could also be spent by
  the victim in the same tick.
- **Market.** A buyer's budget is what it has not already committed this tick. The Java engine gave
  a buyer with no budget entry an unlimited one after a first zero-cost fill. Orders with a
  non-finite price or quantity never trade. Orders of a faction that no longer exists are skipped.
- **No ghosts.** A raid or market order by a faction id that is not in the match moves nothing
  (it used to mint resources into a stockpile nobody owns).

`Resolver::resolve_audited` exposes the tick's ledger flows; the fuzz test asserts, on every tick,
that no physical resource is created or destroyed except by production, upkeep and the documented
sinks, and that no stockpile is ever negative or non-finite.

### 2.2 Milestones happen once

- **`ColonyFounded`.** `Colonize` was a stub: it announced a colony and changed nothing, so a bot
  re-submitting it produced the event every tick. Colonising now **transfers the system** to the
  actor (the system must be unowned, the delivering fleet must be the actor's and parked there),
  marks it explored, and emits the event once. A race for the same system in one tick is won by the
  lower faction id.
- **`FactionEliminated`** was emitted on every tick a faction stayed eliminated. It is now emitted on
  the tick of elimination only. **Elimination is terminal** (07 §3: "its Sovereign becomes a
  spectator"): the eliminated faction's fleets are disbanded on that tick, so it can neither colonise
  nor conquer its way back in and be eliminated a second time. A faction that *begins* a match with
  fleets but no system (a nomad start) is not touched — only the transition disbands.
- **`AllianceFormed` / `TreatySigned`.** A second acceptance between the same pair no longer forms
  the treaty again.
- An eliminated faction cannot win on points: the economic target and the hard-tick-limit leader are
  taken among the factions still in the game.

### 2.3 State stays bounded

- Fleets with no ships left are removed at the end of the tick (the Java engine kept them forever
  and re-fought interception battles against them — most of its `BattleResolved` events).
- Closed, filled and expired market orders are dropped at the start of the next tick.
- Broken, declined and expired treaties are swept; a treaty past `expiresTick` expires.
- Repeated identical treaty proposals do not pile up.

### 2.4 Other corrections

- **Deficit attrition preserves a moving fleet's ETA.** Rebuilding the fleet after attrition dropped
  its `etaTicks`, stranding it mid-lane forever.
- **Espionage `INCITE_UNREST`** reduces the planets' populations (saturating at zero), not only the
  system aggregate, so the two no longer disagree.
- **Kardashev rating** sums a faction's systems in ascending id order, explicitly, so the
  floating-point sum does not depend on how the systems happen to be stored.
- Arithmetic that could overflow or divide by zero on adversarial but valid states (planet index,
  treaty expiry, population) saturates instead of panicking.

## 3. Balance profile

- The biome key `gas` is now **`gasGiant`** (the `Biome` enum's own config key) in both shipped
  profiles. The engine's `gas`/`gasGiant` fallback is gone.
- **The loader is strict.** An unknown or missing key in an enum-keyed table is an error, not a
  silently ignored entry. See `docs/specs/balance-config.md` § "Strict loading".

## 4. Orchestrator

Tests: `backend/crates/orchestrator/tests/tick.rs`, `sovereign.rs`, `long_match.rs`.

- **`TickResult.outbox` carries everything said in a tick, with its sender.** Messages sent in the
  action phase — free text and validated `SendMessage` actions — used to be dropped. They are now
  routed into the outbox alongside the negotiation messages. The caller threads `outbox` into the
  next tick with `TickContext::with_inbox`; each tick's outbox starts empty, so mail is delivered
  once. `TickResult.messages` (no sender) is kept for existing callers and superseded by `outbox`.
- **The view tells a seat what it needs to avoid a rejection** (fields appended to the wire shape):
  `atWarWith`, `self.techResearching`, `laneNeighbours` on own systems and own fleets,
  `hasActiveShipyard` on own systems. None reveals anything the fog rules did not already reveal.
- **The scripted bots stop nagging.** Every rung is conditioned on the view, and a `RetryBook`
  backs off (1, 2, 4 … 32 ticks) from any one-shot action that comes back unchanged. A bot is asked
  once per negotiation round and once for the action phase; it gives the same answer each time.
  - `ScriptedSovereign` develops (Shipyard, then the producer of its thinnest stockpile), expands
    (moves an idle fleet along known lanes to a neutral system, then colonises it), researches a
    short queue of prerequisite-free techs, greets each neighbour once and proposes / accepts
    Non-Aggression pacts.
  - `AggressiveScriptedSovereign` builds, colonises what its fleets stand on, researches the
    corvette doctrine, declares war **once**, moves a fleet into strike range and attacks.

## 5. Left as designed (and why)

These were examined and deliberately not changed — they are design or balance decisions, not bugs.

| Behaviour | Why it was left |
|---|---|
| `BuildFleet`, `ProposeTrade`/`AcceptTrade`/`DeclineTrade`/`WithdrawTrade` and the `Terraform` action validate but have no resolution effect; `EstablishRoute` only announces | Unimplemented mechanics, not defects: there is no ship cost or build time in the balance profile to implement `BuildFleet` against. **Consequence: fleets cannot be replaced**, so wars burn out once the starting fleets are gone |
| Victory hold-timers in the profile (`wonder.holdTicks`, `economic.orTopForTicks`, `kardashev.ascensionHoldTicks`) are not read | The conditions fire on the first qualifying tick. Implementing the timers changes when matches end; needs a design decision |
| Domination can fire very early (a 60 % share of a small active map is a handful of systems) | Balance, as discussed in 08 §9.1 |
| Under a non-Survival victory condition, a sole survivor does not win until the hard tick limit | 07 §1 lists "all rivals eliminated" under Survival only |
| An open-ended treaty has no expiry, so its break penalty scales with an effectively infinite remaining duration | Formula from 04; needs a cap chosen by a designer |
| Blockades and sabotage are permanent | No lifting rule is specified |
| A new colony starts at population 0 and `floor((pop + 1) × growth)` keeps it there; colonising is free | Economy tuning |
| Deficit attrition rounds up, so a one-ship fleet dies on the first deficit tick | Tuning of `deficitAttritionRate` |
| `FirstContact` is per system, not per faction pair | Event semantics, harmless |
| A terraformer has no `buildTimes` entry (`terraformerStep` is used) | By design (E1-08) |

## 6. Effect on the recorded fixtures

The Java-recorded fixtures are kept as **inputs**; where the fixed engine produces different
outputs, the expected outputs now live in Rust-golden sidecars. See
`backend/crates/engine/tests/fixtures/README.md` and
`backend/crates/orchestrator/tests/fixtures/README.md`.
