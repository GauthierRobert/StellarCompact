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
| **No existence oracle.** A fleet named as the actor's own (`MoveFleet`, `Colonize`, `Attack`, `Blockade`, `Raid`); an offer answered or withdrawn; a treaty answered or broken; the target of `Attack` on a fleet | a missing id was `TARGET_UNKNOWN` ("does not exist"), a rival's `NOT_OWNED` — and an out-of-reach rival fleet answered with its owner (`NOT_AT_WAR`, `TREATY_FORBIDS`) — so guessed ids could be probed through the re-prompt | one not-owned-or-unknown verdict each (`NOT_OWNED`, same message); a fleet target that is missing **or** a rival's out of reach → `TARGET_UNKNOWN`, same message (`docs/specs/agent-io-schema.md` §4, `tests/validation_no_existence_oracle.rs`) |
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

- **With the price list in the view (`rules`, built by `WorldViewBuilder::build_with_profile`) the
  bots play the full rule set** and budget each tick so nothing they order is rejected: paid
  colonies, producers placed by biome yield, Research Labs, Market Hub, Terraformer and terraform
  steps, hulls from the yard (home guard; a war fleet for the aggressor, which attacks only what it
  can outgun and capture), routes, trade offers and book orders, Trade Pacts, Alliances in wartime
  with aid (`Tribute`) to allies, Ceasefires, one `Explore` per foreign faction met, blockades and
  raids on sighted enemy routes. Without `rules` they keep the behaviour above.

## 5. Left as designed (and why)

These were examined and deliberately not changed — they are design decisions, not bugs.

| Behaviour | Why it was left |
|---|---|
| `FirstContact` is per system, not per faction pair | Event semantics, harmless |
| A terraformer has no `buildTimes` entry (`terraformerStep` is used) | By design (E1-08) |
| `DemandTribute` only announces itself; paying is the target's free choice (`Tribute`) | A demand is diplomacy, not a rule |
| A route's `kind` is recorded but all kinds pay the same | No per-kind rule is specified |

Everything else this table used to list (ship building, trading, routes, terraforming, hold
timers, the sole survivor, the break-penalty cap, lifting blockades and sabotage, colony cost and
growth, attrition rounding, the honoured-treaty reward) is now implemented — §6.

## 6. Mechanics completed in Rust

Every number below is a balance-profile key (`docs/specs/balance-config.md`, "Completed
mechanics"). Tests: `backend/crates/engine/tests/resolve_mechanics.rs` (rule by rule),
`resolve_fuzz.rs` (conservation, strict validation and replay under random orders),
`backend/crates/orchestrator/tests/balance_sim.rs` (whole matches).

| Mechanic | Rule |
|---|---|
| **BuildFleet** | Only at an owned system with an *active* Shipyard. The hull's cost (`shipyard.costs`) is paid when it is queued; it takes `shipyard.buildTimes` ticks; a system's yard holds `shipyard.maxQueuePerSystem` hulls. A finished hull joins the owner's lowest-id fleet parked there or founds a new one; at `shipyard.maxFleetsPerFaction` fleets it waits in dock until a fleet is parked there. A sabotaged yard pauses; a captured system scraps its queue (no refund). |
| **Directed trade** | `ProposeTrade` records an offer (no Influence, a real exchange, no duplicate of an open one, at most `trade.maxOpenOffersPerFaction`); nothing is reserved. `AcceptTrade` settles both legs atomically through the ledger, or neither: a proposer who can no longer deliver voids the offer and loses `trade.reputationPenaltyFailedDelivery`; an acceptor who cannot pay leaves it open. A completed trade gives both sides `trade.reputationGainPerTrade` (up to `trade.reputationGainCap`) and emits `TradeCompleted`. `DeclineTrade` / `WithdrawTrade` close it; it expires after `expiresIn` (default `trade.offerDefaultTicks`, at most `trade.offerMaxTicks`). |
| **Market order book** | `PlaceOrder` (new action) rests an anonymous limit order on the book of a Market Hub system the actor may trade at (its own, or a trade partner's). Each tick every `(hub, resource)` book is crossed by price-time priority; a match clears at the price of the order that rested first, for as much as the orders, the seller's goods and the buyer's funds allow, settled in `market.currency`. Orders rest `trade.orderDefaultTicks` unless given, `trade.maxOpenOrdersPerFaction` at most; `WithdrawTrade` cancels one. |
| **EstablishRoute** | Between two lane-joined systems; the actor owns one end and the other is its own or a trade partner's (Trade Pact / Alliance). Costs `routes.setupCostPerVolume x volume` (volume at most `routes.maxVolume`); slots are `routes.baseRoutesPerFaction + routes.routesPerMarketHub x active hubs`. A working route yields `routes.yieldPerVolume x volume` per tick split over the resources it hauls, charges `routes.upkeepPerVolume`, and pays the partner at a foreign end `routes.partnerShare` of the yield. A route is suspended while its far end is neither the owner's nor a partner's and dropped when the owner holds neither end. |
| **Blockade / Raid** | A blockade needs a hostile fleet in range of an endpoint, emits `RouteBlockaded`, stops the route's yield and **lifts by itself** on the first tick no hostile fleet sustains it. A raid takes that tick's cargo. |
| **Terraform** | Needs `terraformingI`, a finished Terraformer on the planet that is not mid-step, and a rung left on `construction.terraformChain`. Each order pays `construction.terraformStepCost` for **one** step of `construction.buildTimes.terraformerStep` ticks; completion moves the biome one rung up and emits `PlanetTerraformed`. An idle Terraformer does nothing. |
| **Victory holds** | The active condition must be *kept* for its hold (`domination.holdTicks`, `diplomatic.holdTicks`, `wonder.holdTicks`, `kardashev.ascensionHoldTicks`); starting a hold emits `VictoryImminent`, losing the condition or a change of holders resets it. The economic lead needs `economic.orTopMinShare` of the target for `economic.orTopForTicks`. **A sole survivor wins at once** under every condition. See 07. |
| **Colonies** | `Colonize` needs the fleet in the system and `colonisation.cost x (1 + costGrowthPerSystem x (owned systems - 1))`. The colony starts with `colonisation.starterPopulation` and every planet of a fed system grows by at least `colonisation.minGrowthPerTick` until its cap. Every owned system yields `colonisation.systemBaseYield` whatever is built there; Energy, Minerals and Food *production* stops at `colonisation.storagePerSystem x owned systems` (trade, tribute and plunder are never capped). |
| **Capture** | Winning an assault takes the system only if the fleet's attack power reaches `combat.captureMinAttackPower` (scouts and freighters cannot conquer). An owned system's population defends it: `population x combat.militiaDefensePerPop x combat.terrainDefenseMod` is added to its defence. |
| **Treaties** | The break penalty is `penaltyBreakTreaty x enforcement weight x min(ticks remaining, diplomacy.reputation.breakPenaltyMaxTicks)`, so an open-ended treaty is no longer infinitely costly. Accepting a `CEASEFIRE` **ends the war** between its parties. |
| **Alternate victory** | `victory.alternate` names a second condition that also wins, evaluated after the primary with its own hold (`ALTERNATE`); absent, only the primary counts. With Economic as either condition both of its rules run: the Influence target and the timed lead. See 07 §1. |
| **Honoured treaties** | An `ACTIVE` treaty that reaches its `expiresTick` unbroken gives every signatory `diplomacy.reputation.gainHonourTreaty`, once, on the tick it lapses. A proposal that lapses unanswered, a declined one and a broken treaty give nothing. (An open-ended treaty never expires, so it is never "honoured to term".) |
| **White peace** | A war in which neither side has fought the other — no battle, no raid — for `war.whitePeaceQuietTicks` ticks (counted from the declaration or the last such act; 0: never) ends by itself at the start of the diplomatic step: the war is removed, an open Ceasefire proposal between the two lapses, and unless an active Ceasefire already binds them one is recorded for `war.whitePeaceCeasefireTicks` ticks (`treaty:<a>:<b>:ceasefire:<tick>:peace`) and announced with `TreatySigned`. It binds like any Ceasefire (no `DeclareWar` until it is broken or lapses) and, kept to its end, is an honoured treaty. A war with an eliminated faction is left alone. |
| **Raid escorts** | A raid that lands puts the route under escort: further raids on that route do nothing for `routes.raidCooldownTicks` ticks (0: a route can be raided every tick). One raid, one `RouteRaided`. A faction that sights the route sees the escort in its view (`sightedRoutes[].escorted`). |
| **Announced Influence lead** | The economic lead (`INFLUENCE_TOP`) emits `VictoryImminent` for the leader on the tick it starts and each time it passes to another faction, exactly like the holds on the primary and the alternate condition. No state changes with it: only the event stream. |
| **Standing from trade** | The reputation a completed directed trade earns is `trade.reputationGainPerTrade x min(1, smaller leg / trade.reputationFullValue)`, the legs measured in summed physical units (0: the full gain whatever the size). Token exchanges no longer farm reputation. |
| **Sabotage** | A sabotaged building is back in service after `espionage.sabotageRepairTicks` ticks (0: never). |
| **Attrition** | A stack loses `floor(count x deficitAttritionRate)` ships per deficit tick, and the fractional remainder is a seeded roll (gameSeed, tick, fleet) — a one-ship fleet no longer dies on the first deficit tick. |
| **Elimination** | A faction with no system is eliminated when it has just lost its last one (its fleets are disbanded) or when it has no fleet left either: a nomad faction that never settled plays on while it has ships. |

New `PublicEvent` kinds: `RouteBlockaded`, `TradeCompleted`, `PlanetTerraformed`,
`VictoryImminent`. New action: `PlaceOrder`. New `GameState` fields are `#[serde(default)]`: a state
recorded before them loads unchanged. The last five rows of the table (alternate victory to
standing from trade) added no event kind, no action and no view field; they added the profile keys
they name, the hold key `ALTERNATE`, and one state field, `marks` — the last tick two factions at
war fought (`war:<a>|<b>`) and the last tick a route was raided (`raid:<routeId>`), swept every
tick, omitted from the JSON form and the canonical hash while empty. A profile without the new
keys plays as before (no alternate, no white peace, no escort, flat trade standing); only the
honoured-treaty reward applies to every profile, because `gainHonourTreaty` was always there.

## 7. Effect on the recorded fixtures

The honoured-treaty reward moved the four differential fixtures from the first tick a treaty lapses
(their embedded profiles carry `gainHonourTreaty`); the balance pass of 08 §10 moved everything
played on the shipped profiles. All of it was re-blessed into the Rust-golden sidecars; no JVM
recording was touched.

Announcing the Influence lead changed no state hash: in the engine's differential fixtures only
the `victory ECONOMIC` sub-step digest moved (14 ticks of `small`, 94 of `famine`), and the
orchestrator sidecars moved with the bots' new play (victory awareness, 08 §10) — three of seven
matches, `frontier3_scripted` now decided on prestige at tick 118 instead of 148.

The Java-recorded fixtures are kept as **inputs**; where the fixed engine produces different
outputs, the expected outputs now live in Rust-golden sidecars. See
`backend/crates/engine/tests/fixtures/README.md` and
`backend/crates/orchestrator/tests/fixtures/README.md`.
