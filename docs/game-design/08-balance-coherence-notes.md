# Game Design 08 — Balance-Coherence Notes (X-02 recurring pass)

> **Status:** review + emergent-behaviour notes. This is the recurring X-02 coherence
> pass over the full E1–E9 ruleset. It is a living document: re-run and amend it whenever
> a balance constant or a resolver changes.
>
> **Scope of authority.** This pass guards the 50/50 force↔diplomacy balance and overall
> coherence. It proposes config/spec edits only; it does **not** touch engine code.
> Implementation gaps it finds are handed to `game-engine-developer`.
>
> **Config changes applied this pass: NONE.** The two shipped profiles
> (`backend/engine/src/main/resources/balance/small-default.json`,
> `large-persistent.json`) are internally coherent. Every concrete concern below is
> either (a) an *engine implementation gap* — a config knob that exists and validates but
> is not yet read by any resolver, which is a code task not a tuning task — or (b) a
> *debatable* tuning point flagged for a future pass rather than applied, to avoid
> perturbing the golden state-hash determinism tests. See §6 for the explicit list.

---

## 1. Method

Read all of `docs/game-design/00–07`, `docs/specs/balance-config.md`, both shipped
profiles, and every resolver that consumes a constant (economy, combat, interdiction,
diplomacy, espionage, influence, market, scoring, victory, progression, season). Each
verdict below is grounded in how the constant is *actually used* in code, not only how
the spec describes it.

Key arithmetic identity used repeatedly: Influence is an exponentially-decayed stock, so
a faction holding a steady per-tick accrual `A` against `decayRate d` converges to a
ceiling of **`A / d`** (geometric series). This is the single most important lever for
judging economic/prestige victory feasibility.

---

## 2. Per-pillar viability verdict

| Pillar | Path to win / influence on outcome | Verdict | Notes |
|---|---|---|---|
| **Economy** | Out-produce, out-trade; bankroll military or prestige; feeds `economy`+`influence` score weights | **Viable** | Production is `base(biome)×popFactor×techMult` per active building; upkeep + deficit attrition (0.10/0.07) make overextension self-correcting. Cutting a rival's routes is a real strangulation lever (blockade scales Influence + market throughput). |
| **Diplomacy** | DIPLOMATIC victory (alliance ≥ majority %); ECONOMIC via influence; alliance vote-pooling; coalition vs. warlord | **Viable but soft** | Alliance grouping (transitive closure of ACTIVE alliances) is correctly aggregated for DOMINATION/DIPLOMATIC. **Gap:** reputation has no *mechanical* market teeth in-engine (see §3.1) — diplomacy's bite currently depends on agent reasoning, not an engine penalty. |
| **Force** | DOMINATION (≥60%/65% systems); SURVIVAL; capture transfers territory | **Viable, correctly costed** | Every military edge carries a built-in cost: seeded variance band, two-sided attrition (`lossFractionWinner` 0.25/0.30), occupation loyalty drop, reputation hit on unprovoked war, deficit attrition from fleet upkeep. Force is strong but not strictly dominant. ✔ matches 05 §8 intent. |
| **Espionage** | Sub-war pressure: steal tech/resources, sabotage, incite unrest; counter-intel defence | **Viable as support, not a solo win** | Correct: espionage is a harassment/equaliser layer, no victory condition keys off it. Costs escrowed win-or-lose; detection costs reputation; counter-intel tech meaningfully shifts odds. |
| **Influence/Prestige** | ECONOMIC (influence target) and WONDER conditions; large score weight (2.0) | **Viable; gated correctly** | Accrual sources (capitals, monuments, trade volume, treaties) all wired. Decay forces *sustained* behaviour, not a one-time spike. Targets are reachable only by a committed economy/diplomacy build (see §4). |

**Bottom line: no single pillar dominates.** The force↔diplomacy 50/50 holds *in the
config*. The one place it is weaker than the design doc promises is that reputation's
"trade terms close against a warlord" effect (04 §3) is, in the current engine, an
*agent-behavioural* expectation rather than an engine-enforced one. That is an engine
gap, not a number to tune — flagged in §3.1 and §6.

---

## 3. Coherence findings

### 3.1 Reputation teeth are partly behavioural, not mechanical (ENGINE GAP — not config)

`docs/game-design/04 §3` promises reputation has **mechanical** consequences: better
trade prices, more route partners, coalition formation. In the engine today:

- Reputation is **written** (break-treaty penalty, unprovoked-war penalty,
  espionage-detection penalty) and **read** only by `Scoring` (weight 1.0) and the
  SURVIVAL tie-break leader selection.
- `MarketResolution` contains **no reference to reputation** (confirmed by grep). A
  serial treaty-breaker is *not* mechanically offered worse market fills.

This is internally consistent (nothing is contradictory), but it means reputation's
"teeth" currently bite only through (a) the score weight and (b) whatever the LLM agents
choose to do with the public score. For an all-AI game that is *partially* fine — agents
can read reputation in their WorldView and refuse to deal — but the design intent is that
the engine itself applies a floor of consequence so that even a careless agent pays.

- **Verdict:** acceptable for now; reputation is not *toothless* (war/break penalties are
  large and visible, and feed score). But it is the weakest link in the 50/50 promise.
- **Recommendation (engine, not config):** hand `game-engine-developer` a future card to
  let reputation modulate market matching (e.g. a price-improvement/penalty band keyed off
  the counterparty's reputation) and/or treaty-acceptance gating. Until then, the
  agent-prompt layer must surface reputation prominently so agents enforce it socially.
- **No config change** — there is no existing knob for this; inventing one would require
  engine support first (spec-before-code, rule 7).

### 3.2 `gainHonourTreaty` validated but never awarded (ENGINE GAP — not config)

> **Closed.** An `ACTIVE` treaty that reaches its `expiresTick` unbroken now gives every signatory
> `gainHonourTreaty` (11 §6, "Honoured treaties"). The text below is the original finding.

`diplomacy.reputation.gainHonourTreaty` (5.0 in both profiles) is required `> 0` by the
loader and documented as "awarded for honouring a treaty **to term** (on expiry)". No
resolver applies it: `DiplomacyResolution` only ever flips treaties to `EXPIRED` on a
**decline** (no reward — correct) and there is no treaty-expiry sweep that detects an
ACTIVE treaty reaching `expiresTick` and credits the honour reward.

- **Consequence for balance:** the *only* reputation movements that actually fire are
  **negative** (break, war, espionage). Reputation can therefore only ratchet downward in
  the current engine, which undercuts the "sustained peaceful commerce raises reputation"
  half of 04 §3 and makes a recovered reputation impossible. This is a real coherence hole
  in the reputation economy, but it is a **missing resolver**, not a wrong number.
- **Recommendation (engine):** add a treaty-expiry honour sweep in the EVENTS or
  DIPLOMATIC step that, when an ACTIVE treaty's `expiresTick <= tick`, flips it to EXPIRED
  and credits each signatory `gainHonourTreaty` (optionally ×`treatyEnforcement[type]` for
  symmetry with the break penalty). Hand to `game-engine-developer`.
- **No config change.**

### 3.3 `warExhaustionPerLoss` validated but not accrued (KNOWN-DEFERRED — not config)

> **Partly addressed.** Exhaustion per loss is still not accrued, but a war nobody fights now ends
> by itself (white peace, `war.whitePeaceQuietTicks`; 11 §6). The text below is the original finding.

`combat.warExhaustionPerLoss` (1.0) is validated `> 0` and the `BalanceProfile.Combat`
doc explicitly says "later cards surface it for war termination". `CombatResolution`
applies losses but does not accumulate exhaustion onto any faction field (no exhaustion
field exists on `Faction` yet). This is a **planned deferral**, not an imbalance: the
WorldView-surfaced war-exhaustion signal of 05 §7 is a future card. Recorded here so the
next pass re-checks it once the field lands. **No config change.**

### 3.4 Break-treaty penalty is unbounded by remaining duration (COHERENT, but watch)

`breakTreaty` penalty = `penaltyBreakTreaty (0.5) × treatyEnforcement[type] × remainingDurationTicks`.
For an open-ended treaty `expiresTick = Long.MAX_VALUE`, so `remaining` would be
astronomically large — **but** in practice treaties are minted with a finite `duration`
or this term explodes. With an explicit duration this is well-behaved and intentionally
makes breaking a *long, important* treaty (alliance weight 3.0, long remaining term) very
costly — exactly the 04 §3 "scales with treaty weight × remaining duration" design.

- **Coherence note:** if an agent signs an **open-ended** Alliance (`duration` omitted →
  `Long.MAX_VALUE`), breaking it produces a numerically enormous (effectively infinite)
  reputation loss. That is arguably *correct* (betraying a permanent alliance should be
  ruinous) but it is a sharp cliff with no config cap. There is no `maxBreakPenalty` knob.
- **Verdict:** internally consistent; flag for design discussion only. A future
  refinement could cap remaining-duration at a configurable horizon so open-ended and
  very-long treaties don't produce unbounded penalties. **No config change this pass**
  (would require a new knob + loader support = engine work).

### 3.5 Tech gating is reachable and the DAG is acyclic ✔

Verified the `prereqs` DAG in both profiles: roots are the four economy/statecraft/
corvette/diplo nodes; the longest military chain is `corvetteDoctrine → cruiserDoctrine →
capitalDoctrine` (small-default cost 40+80+160 = 280 Tech, times 5+8+14 = 27 ticks;
large 60+120+240 = 420, times 12+20+36 = 68). With frozen-world labs yielding 4–5 Tech
× popFactor × research-lab count, capital ships are a genuine mid/late investment, not an
opening move. `terraformingI` correctly gates behind `improvedExtraction`;
`monumentalWorks` behind `marketNetworks`; `intelligenceAgency` behind `diplomaticCorps`.
No orphan unlock (every `unlocks` key is a real building/ship spec). **Coherent.**

### 3.6 Economy does not run away or stall ✔

- **Runaway check:** production scales with population (`1 + pop×productionPerPop`), and
  population is capped (`baseCap + Σ capByBuilding`), so per-planet output has a ceiling.
  Tech multipliers are multiplicative but bounded (max ~1.5 per resource line). No
  unbounded compounding loop exists. ✔
- **Stall check:** starter stockpile (120/120/80/20/0) covers several early buildings
  (mine 30, farm 25 minerals). Oceanic home (food 6.0 × pop) plus a farm seeds positive
  food, so population grows and bootstraps production. A faction that over-builds upkeep
  hits deficit attrition (self-correcting), not a hard stall. ✔
- **Upkeep vs. yield:** e.g. a mine costs 1 energy upkeep and yields `4–5 minerals ×
  popFactor`; a research lab costs 2–3 energy for `4–5 tech × popFactor`. Energy must be
  generated (solar/desert/gas) to sustain the build economy — a deliberate, coherent
  tension that makes desert/gas worlds strategically valuable. ✔

### 3.7 Influence accrual is neither trivial nor unreachable ✔ (see §4 for the math)

### 3.8 Progression carry & season weights are sane ✔

- `small-default`: SMALL, `seatThresholdScore 0` (open funnel), `reputationCarryWeight 0`
  (clean start). Correct for the free on-ramp.
- `large-persistent`: LARGE, `seatThresholdScore 60`, `winGrantsSeat true`,
  `reputationCarryWeight 0.5`, `minMatchesForSeat 3`. A seat demands either a win or a
  ≥60-score body of work across ≥3 matches — a real but clearable bar. Carry is
  identity+half-reputation only; `starterStockpile` is identical to small, so **no
  material advantage crosses the boundary** (07 §6 / 06 §5 honoured). ✔
- Season aggregate `1.0×Σscore + 25×wins + 2×matchesPlayed`: winBonus (25) is meaningful
  relative to a typical single-match score in the tens, without swamping the score sum
  over a multi-match season. Participation (2) is a small anti-zero floor. Sane. ✔

---

## 4. Quantitative feasibility of the influence/prestige targets

Using the `A/d` ceiling identity:

**small-default** (`decayRate 0.02`, so ceiling = 50×A; `perCapitalSystem 1.0`,
`perMonument 3.0`, `perActiveTreaty 0.5`, `perTradeVolume 0.5`):
- A mid-game faction with ~5 systems, 1 monument, 2 treaties, ~10 units of route volume:
  `A ≈ 5 + 3 + 1 + 5 = 14/tick` → ceiling ≈ **700**.
- ECONOMIC target is **1000** → requires a *dedicated* prestige build (multiple monuments,
  large trade web, more treaties). Reachable but not incidental. **Note:** small-default's
  *active* condition is DOMINATION, so 1000 is the informational/alternative target, not
  the win line — appropriate.
- DOMINATION at 60% of systems on a 4-faction small map is the primary, and is achievable
  by a committed military/expansion run within the 300-tick survival fallback. Coherent.

**large-persistent** (`decayRate 0.01`, ceiling = 100×A; `perMonument 4.0`):
- ECONOMIC target **10000** → needs sustained `A ≈ 100/tick`: a deep empire (e.g. ~20+
  systems, several monuments, a broad trade web). Deliberately a long-campaign prestige
  win, not a sprint. The *active* condition is SURVIVAL (`tickLimit 5000`), so 10000 is
  again the alternative path. **Coherent — appropriately hard.**
- WONDER: 5 active monuments. At 250 minerals + 80 tech and 30 ticks each, that is a
  major, defensible late-game project — correct prestige pacing.

**Verdict:** influence targets are *reachable by the intended specialist build and not by
accident*. The decay rates correctly prevent a one-tick spike from clinching a win.

---

## 5. Emergent-behaviour predictions

1. **Coalition-vs-warlord is the intended Schelling dynamic, but relies on agents.**
   With reputation lacking engine-side market teeth (§3.1), whether a low-reputation
   aggressor actually gets economically isolated depends on the agents *choosing* to
   refuse trade. Strong agents will; weak local models may not. **Risk:** against weak
   models, pure-rush may over-perform because the diplomatic punishment is not engine-
   enforced. *This is the single biggest threat to the 50/50 balance in practice* and the
   reason §3.1 is the top engine recommendation.

2. **Reputation can only fall (until §3.2 is fixed).** Until the honour-on-expiry reward
   lands, every match's reputations drift downward as wars/breaks accumulate. Over a
   *persistent* large campaign with 0.5 carry weight, this means carried reputation
   trends negative for everyone — a mild but real long-run distortion. Fixing §3.2 closes
   this.

3. **Turtle/defensive play is mildly favoured in fleet-vs-fleet** because defensive
   stance modifiers (DEFENSIVE def 1.3/1.35) plus terrain (1.25/1.3) plus defense platform
   (1.5/1.6) stack on the defender in a *system assault*, while attacker only gets stance
   (AGGRESSIVE 1.3/1.35). This is **intended** (assaulting a fortified system should be
   expensive) and is balanced by the attacker choosing *when/where* and by occupation
   cost on the defender's lost systems. Watch that it doesn't make all conquest
   uneconomical on the large profile, where the multipliers are slightly higher.

4. **Blockade is a strong, cheap economic weapon.** `blockadeThroughputFactor` 0.75/0.85
   removes most of a route's throughput *and* the matching Influence, with no resource
   cost to the blockader beyond fleet upkeep and positioning. Expect agents to favour
   blockade over open assault as the efficient sub-war pressure tool — which is exactly
   the 05 §5 grey-zone design. Coherent; no change.

5. **Espionage `inciteUnrest` synergises with conquest.** Incite unrest (pop/loyalty
   loss) softens a target before assault, and a freshly captured low-loyalty system is
   itself extra-vulnerable to incite unrest (occupation brake). Expect espionage+force
   combos. Intended and self-limiting (detection costs reputation). Coherent.

6. **Capital ships are a tempo gamble.** 280–420 Tech + ~27–68 ticks to reach
   `capitalDoctrine`, plus high upkeep (5–6 energy, 4–5 food per capital). A faction that
   over-invests in capitals while neglecting energy/food generation will hit deficit
   attrition and *lose* those expensive ships without a fight — a clean, coherent
   self-correction that punishes naive rush. Good.

---

## 6. Prioritised action list

### Hand to `game-engine-developer` (code, not config):

1. **[High] Reputation market teeth (§3.1).** Spec then implement reputation modulating
   market matching and/or treaty-acceptance, so the 50/50 force↔diplomacy promise is
   engine-enforced rather than agent-dependent. *Spec-before-code: amend
   `docs/specs/balance-config.md` market block with the new knob before coding.*
2. **[High] Treaty-honour-on-expiry reward (§3.2).** Add the expiry sweep that credits
   `gainHonourTreaty` so reputation can recover and peaceful play is rewarded; otherwise
   reputation is a one-way ratchet down.
3. **[Medium] War-exhaustion accrual (§3.3).** Already planned ("later cards"); accrue
   `warExhaustionPerLoss` onto a `Faction` exhaustion field and surface it in WorldView
   for war-termination reasoning (05 §7).

### Config / spec (future passes — FLAGGED, NOT applied this pass):

4. **[Low] Break-penalty cap for open-ended treaties (§3.4).** Consider a configurable
   `maxBreakPenaltyHorizonTicks` (or capping `remaining` at the treaty's nominal max) so
   an omitted-duration alliance does not yield an unbounded reputation loss. Requires a
   new knob + loader support → engine work; **flagged only**, not applied.
5. **[Low / watch] Large-profile defender stacking (§5.3).** If large-match play shows
   conquest is uneconomical, a small reduction to `terrainDefenseMod` (1.3) or
   `defensePlatformBonus` (1.6) on `large-persistent` would rebalance. **Not applied** —
   this would change shipped combat constants and **risk the golden state-hash tests**;
   defer until empirical match data justifies it.

### Config changes applied this pass: **NONE.**

No shipped constant in `small-default.json` or `large-persistent.json` was modified.
Every concrete issue is either an engine implementation gap (items 1–3) or a debatable
tuning point deliberately flagged rather than applied to protect the golden-hash
determinism baseline (items 4–5). The profiles are coherent as shipped.

---

## 7. Re-run checklist for the next X-02 pass

- [ ] Did §3.1 (reputation market teeth) land? If so, re-verify the 50/50 balance under
      weak-model agents.
- [ ] Did §3.2 (honour-on-expiry) land? If so, re-balance `gainHonourTreaty` magnitude
      against accumulated negative penalties so net reputation drift is ~neutral for
      peaceful play.
- [ ] Did §3.3 (war exhaustion) land? Tune `warExhaustionPerLoss` against the
      surfacing threshold once a `Faction` exhaustion field exists.
- [ ] Re-confirm no new resolver introduced a hardcoded constant (rule 6).
- [ ] Re-run the `A/d` influence-ceiling check if any `influence.*`, `decayRate`, or
      `economic.influenceTarget` changed.
- [ ] Re-confirm the E10-05 starting-economy floor (§8) still leaves the bulge region able
      to seat `factionCount` homes after any change to biome weights, planet sizing, or
      `homePlacement.*`.
- [ ] (E11, §9) If `MatchBootstrap` ever changes how many neutrals it materialises (currently
      up to `factionCount`), re-derive the small-default DOMINATION `systemPct` against the new
      active-system count so 0.6 stays reachable-but-not-trivial (and still fires the golden
      replay only post-conquest).
- [ ] (E11, §9) If `oceanic.energy` or `homePlacement.homeBiome` changes, re-check that a
      starting home stays Energy-sustainable (a cradle solar array must out-produce marginal
      producer upkeep) without becoming an Energy runaway.

---

## 8. E10-05 — Fairness floor (F4) + economic-victory reconciliation (F6)

Applied in card E10-05 (config + galaxy generator + spec), closing the two fairness/
reachability findings of `docs/game-design/09-three-agent-sim-findings.md`. Unlike the
NONE-applied passes above, this pass **does** change shipped numbers — but only additive,
fairness-restoring ones (the home-placement floor is inert by default; the small-default
economic retune lowers an unreachable target to a documented one). The galaxy home
placement is procedural and is **not** part of the engine's golden tick-hash baseline, so
the floor does not perturb the determinism fixtures.

### 8.1 F4 — Starting-economy floor on home placement

**Finding.** The sim dealt one faction a 1-planet home and another a 7-planet home — a 7×
economic gap from the seed alone. `HomePlacementGenerator` guarded only the *relative*
spread (`qualityToleranceFraction = 0.35`, homes within 35% neighbourhood quality); it had
no *absolute* floor, so an entire band of low-but-similar-quality homes could be dealt, and
the scenario that bypassed the generator showed how decisive a starved home is.

**Design.** Two new, config-driven, deterministic floors are layered on the candidate set
*before* quality scoring (so a starved home is neither a band anchor nor a band member):

- `homePlacement.minHomePlanetCount` — the home system's own planet count must be ≥ this.
  Directly kills the F4 1-planet home. Set **2** (small-default) / **3** (large-persistent).
- `homePlacement.minHomeBiomeYield` — the home system's *aggregate base biome yield* (sum
  over its planets of base yields across all four physical resources) must be ≥ this. Catches
  the multi-planet-but-near-barren home (e.g. an oceanic cradle ringed by toxic rubble that
  yields almost nothing). Set **6.0** (small-default) / **9.0** (large-persistent).

**Why these numbers.** An oceanic cradle alone yields FOOD 3 (procedural baseline). A 2-planet
small-default home clearing `minHomeBiomeYield = 6.0` must carry the cradle *plus* a second
body contributing ≥ 3 more yield — i.e. a genuinely workable starting economy, not a lone
food world. Large-persistent is a bigger region with far more cradle candidates, so it can
afford a stricter 3-planet / 9.0-yield floor without starving the 8-home draw. Both floors
are **inert at their defaults** (`minHomePlanetCount = 1`, `minHomeBiomeYield = 0.0`): a
profile that omits them, and the pre-E10-05 5-arg `HomePlacementConfig`/`HomePlacement`
constructors, select exactly as before. The relative guard (`qualityToleranceFraction`) is
unchanged and still applies to the survivors — the floor bounds the *absolute* floor, the
tolerance bounds the *spread*. Both work together; neither replaces the other.

**Coherence check.** The floor can only *shrink* the candidate pool, so it cannot relax
separation or tolerance. If too few cradles clear the floor to seat `factionCount` separated,
balanced homes, placement **fails deterministically** (same clear, repeatable message) rather
than dealing a starved start — the same "fail, don't cram" contract E2-04 already honoured,
now extended to "fail, don't starve". Determinism is preserved: every floor check is a pure
function of `(gameSeed, systemId)` via `SystemGenerator`.

### 8.2 F6 — Economic-victory target reconciled to a documented build

**Finding.** `economic.influenceTarget = 1000` (small-default) against a single-capital
asymptote of `perCapitalSystem / decayRate = 1.0 / 0.02 = 50` — ~20× out of reach for a
do-nothing 1-capital faction; the sim saw all three converge to ~49.

**Decision: retune small-default to a documented build's ceiling (option a), keep large
ambitious-but-documented (option b).** Using the `A/d` ceiling identity from §4:

- **small-default `influenceTarget`: 1000 → 700.** Documented reachable path: a committed
  prestige faction with ~5 owned systems (`5×1.0`), 2 active Monuments (`2×3.0`), ~6 units of
  owned active-route trade volume (`6×0.5`) and ~2 active treaties (`2×0.5`) accrues
  `A ≈ 15/tick`, ceiling `15/0.02 = 750 ≥ 700`. A 1-capital faction (ceiling 50) still cannot
  reach it — ECONOMIC stays the *specialist/expansion* win, not the idle baseline — but a
  competent expansion+monument+trade agent now has a target it can actually walk. small-default's
  *active* condition is DOMINATION, so 700 is the informational/alternative line; the retune
  makes it internally coherent rather than decorative.
- **large-persistent `influenceTarget`: 10000 (unchanged).** With `decayRate = 0.01` the ceiling
  is `100×A`; 10000 needs sustained `A ≈ 100/tick` — a deep late empire (~20+ systems, several
  Monuments at `perMonument 4.0`, a broad trade web). Deliberately a long-campaign prestige win;
  the *active* condition is SURVIVAL, so 10000 is again the alternative path. Left unchanged to
  avoid perturbing the large-profile baseline and because it is already documented-reachable.

**Net effect on the 50/50 balance.** Neither change advantages force over diplomacy: the floor
makes *every* faction's economic start fairer (helping the diplomacy/economy pillars that a
starved faction could never pursue), and the F6 retune makes the prestige/economic win line
honest without making it a sprint. Force still pays its built-in costs (variance, attrition,
occupation unrest, reputation) documented in §2.

---

## 9. E11 — Victory reachability (L3) + home sustainability (L5) on the generated live map

Applied in cards **E11-03** (victory-threshold reconcile) and **E11-06** (planet-slot/upkeep
sustainability), closing findings L3/L5 of `docs/game-design/10-four-agent-live-sim-findings.md`.
Both findings were artefacts of the **pre-E11-01 placeholder bootstrap** (disconnected 2-system
pockets, planet-less neutrals, a single 3-slot home), not of the constants. E11-01 replaced that
stub with the real galaxy generator; this pass re-derives the affected numbers against the
*generated* map and changes exactly one shipped constant (`oceanic.energy`).

### 9.1 L3 — Victory thresholds reconciled (E11-03): **no number changed; reachability documented**

**Finding.** On the old 8-system stub a faction could own **at most 1** system (planet-less
neutrals = nothing to colonise; disconnected pockets = nothing to conquer), so DOMINATION
`systemPct 0.6` (needs ⌈0.6 × 8⌉ = 5) and `economic.influenceTarget 700` (1-capital `A/d`
ceiling = `1.0/0.02 = 50`) were unreachable and every match ran forever.

**Re-derivation against the generated small map.** `small-default` `factionCount 4` ⇒
`MatchBootstrap.build` materialises **4 homes + up to 4 neutrals = 8 active systems**, one
*connected* region, neutrals carrying real planet rosters. A faction can now own **1..8** systems
via colonisation (4 colonisable neutrals) and conquest (rivals reachable). So:

- **DOMINATION `systemPct 0.6` → KEPT.** Needs **5 of 8** (62.5%): reachable (sweep the neutrals
  / conquer a rival / pool an alliance) but demanding real dominance over three rivals — the
  intended "reachable-but-not-trivial". **0.5 was rejected:** ⌈0.5 × 8⌉ = 4 is double the fair
  share of 2 ("biggest of four", not domination), and — decisively — a two-faction alliance owns
  4 systems *at alliance-formation, before any conquest*, so 0.5 would let a coalition win on the
  opening tick. 0.6 is also what the golden replay and `AggressiveMatchTest` are tuned against:
  alpha+gamma reach 4 on alliance-formation but only clear 5 *after* capturing the beta systems,
  so the scenario still exercises combat/capture/elimination before the win fires (lowering the
  threshold would conclude those tests prematurely and break them).
- **`economic.influenceTarget 700` → KEPT.** The E10-05 documented build (≈5 systems + 2
  Monuments + trade + treaties → `A ≈ 15`, ceiling `750 ≥ 700`) is now *attainable* because "≈5
  owned systems" is a real colonisation/conquest target on the generated map rather than the old
  hard cap of 1. Alternative line (`active = DOMINATION`); still unreachable for an idle 1-capital
  faction (ceiling 50) — correct.
- **`large-persistent` → KEPT.** 16 systems; DOMINATION 0.65 ⇒ ⌈10.4⌉ = 11 of 16 (long-campaign,
  and the *alternative* path under `active = SURVIVAL`); `economic 10000` is the E10-05 deep-empire
  build. Coherent on the bigger generated map; unchanged.

**Why no number moved.** The L3 unreachability was a *map* defect (L1/L2), fixed by E11-01. The
guaranteed terminator is the **E11-02 active hard timeout** (`hardTickLimit 500 / 8000`): default
scripted bots colonise but never war, so four scripted seats each end ~2 systems and nobody hits
5 — the timeout then concludes with the deterministic `Scoring.rank` leader. DOMINATION/ECONOMIC
are reachable *aspirations* for aggressive/LLM seats; the timeout is the floor that makes every
match end. This is internally coherent and needs no threshold change — only the documentation that
the generator (not a new constant) closed L3.

### 9.2 L5 — Home sustainability (E11-06): **`oceanic.energy` 0.0 → 1.0 (both profiles)**

**Finding.** A starting home bled Energy monotonically (5000 → 1513 over ~874 ticks, trending to
deficit). Root cause: the mandated cradle biome `oceanic` had `energy = 0.0`, and a `SOLAR_ARRAY`
produces `biome.energy × popFactor`, so a solar array on the *guaranteed* (oceanic) home planet
produced **nothing**. The bot's E10-02 "SOLAR_ARRAY-when-low" heuristic therefore could not fix
the deficit — every mine/farm/lab (1–2 Energy/tick upkeep) drained Energy with no in-home source.

**Fix (least-invasive, config-only).** `oceanic.energy: 0.0 → 1.0` in **both** profiles (parallel;
oceanic food stays 6.0 small / 8.0 large). Because `homePlacement.homeBiome = oceanic`, *every*
home now has a dependable Energy source: a cradle solar array yields `1.0 × popFactor` (≈1.5 at the
food-rich cradle's typical population), covering several producers' upkeep. The energy-floor
heuristic now genuinely self-corrects, so the home stabilises around the floor with a balanced
mine/solar mix instead of bleeding out.

- **Sustainable, not runaway.** Per-planet Energy is bounded by `popFactor × slot count`; solar
  arrays compete with mines/farms for finite slots; Energy is not an Influence/victory resource —
  no snowball. The economy still pressures expansion (minerals hoard until the E11-05 shipyard
  sink; more systems = more slots) and the **E10-04 brownout intent is preserved** (over-mine and
  neglect solar ⇒ still brown out; the home just now has a viable *in-home* recovery path).
- **Coherence.** Mine taper (F3) and brownout (F2) untouched. The E10-05 `minHomeBiomeYield` is the
  *aggregate* base yield across all four resources, so the oceanic cradle's contribution rises
  6.0 → 7.0: the floor gets marginally *easier* to clear (more homes qualify), never harder, and
  the relative `qualityToleranceFraction` guard is unchanged.

### 9.3 Test/golden-hash impact (for the orchestrator's suite run)

- **Engine tests that load the shipped `small-default.json` use no `OCEANIC` planet for a
  production assertion** (`EconomyResolutionTest` exercises TERRAN/ARID/VOLCANIC/FROZEN/DESERT;
  `ReplayScenario` uses ARID/TERRAN/TOXIC). So the `oceanic.energy` change perturbs **no** golden
  economy value or replay hash. `BalanceProfileTest`/`ProgressionConfigTest` assert ranges and the
  `large > small` influence/tick relations only — all still hold.
- **No victory threshold moved**, so `GoldenReplayDeterminismTest` (DOMINATION fires post-conquest)
  and `AggressiveMatchTest` (DOMINATION at 60% after total capture) are unaffected.
- `VictoryEvaluationTest` builds its own per-test profiles (not the shipped JSON); a new
  `dominationReachableOnEightSystemGeneratedSmallMap` case documents the 5-of-8 reconciliation. It
  asserts at-and-below the 0.6 boundary on an 8-system snapshot — no existing case changed.

### 9.4 Net effect on the 50/50 balance

Neither change favours force over diplomacy. The Energy fix makes *every* faction's home
sustainable (it helps the economy/diplomacy pillars a starved home could never pursue, exactly as
the E10-05 floor did), and the victory reconciliation leaves all win lines exactly where E10-05
documented them — now genuinely reachable because the map, not the number, was the blocker. Force
still pays its built-in costs (variance, two-sided attrition, occupation unrest, reputation,
exhaustion) per §2.

---

## 10. Measured balance (completed mechanics, Rust engine)

Reproduce: `cd backend && cargo test --release -p stellar-orchestrator --test balance_sim -- --ignored --nocapture`
(about six seconds). The light half of the same file runs in every `cargo test` and asserts the
envelopes below on a small sample. Every match starts from the profile's real starting position
(`progression.starterStockpile`, one home system, the starting fleets), is played by the two
scripted bots (`S` = `ScriptedSovereign`, `A` = `AggressiveScriptedSovereign`; the lineup string is
the seating order), and is checked every tick: strict validation of the state, resource
conservation through the audit, and a bot asked twice gives the same answer.

### 10.1 What was tuned, and why

| Symptom measured | Change |
|---|---|
| No income before the first building: with paid colonies and hulls a faction could deadlock | `colonisation.systemBaseYield` 2 E / 2 M / 2 F / 0.5 T per owned system |
| Stockpiles grew without bound in peaceful matches (tens of thousands by tick 300) | `colonisation.storagePerSystem` 600 (small) / 1500 (large): production stops at the cap |
| The first faction to three systems snowballed | `colonisation.costGrowthPerSystem` 0.75 (small) / 0.25 (large) |
| Any armed fleet took a home system on arrival; matches ended in ~10 ticks | `combat.militiaDefensePerPop` 0.35; `combat.captureMinAttackPower` 3 |
| Domination fired on the first qualifying tick of a tiny map | `victory.domination` 0.55 held 20 ticks (small), 0.65 held 60 (large) |
| Peaceful matches ran to tick 600 with nothing left to decide | `victory.hardTickLimit` 400 (small) |
| Wars never ended | accepting a Ceasefire ends the war (rule, 11 §6) |
| 24 of 40 small matches ran to the hard limit; peaceful and all-aggressor lineups always did | `victory.alternate` ECONOMIC (rule, 07 §1): 1,500 Influence, or the strict lead with at least 750 (`orTopMinShare` 0.5) for `orTopForTicks` 100 |
| With the alternate, builders won on Influence while a conqueror held most of the map | Influence follows territory: `influence.perCapitalSystem` 1 → 2, `influence.perTradeVolume` 0.5 → 0.25 (small) |
| Mixed small matches ended before tick 100 (corvette rushes, early allied blocs) | `combat.militiaDefensePerPop` 0.35 → 0.5 (small); `victory.domination.holdTicks` 20 → 50 (small) |
| An aggressor at war stopped expanding and stalled just under the domination share | the aggressive bot keeps settling neutral systems with its non-combat fleets while at war |
| A scripted bot proposed an `Explore` from a fleet under way (one rejection) | first contact only counts parked fleets as reach |
| Wars only ended by Ceasefire or elimination | white peace: `war.whitePeaceQuietTicks` 40 / `whitePeaceCeasefireTicks` 30 (small), 400 / 200 (large) (rule, 11 §6) |
| `RouteRaided` flooded the large profile's event stream (1,476 in 6 matches) | raid escorts: `routes.raidCooldownTicks` 12 (small), 40 (large) (rule, 11 §6) |
| Reputation could be farmed with token trades | `trade.reputationFullValue` 30: standing in proportion to the smaller leg (rule, 11 §6) |
| `gainHonourTreaty` was never awarded (§3.2) | a treaty kept to its expiry gives it to every signatory (rule, 11 §6) |
| The bots knew one way to win and ignored a rival about to win (10.5 of the previous pass) | the view names both conditions and each hold's own rule (`rules.victoryAlternate`, `victoryHolds[].condition` / `requiredTicks`); the builder embargoes a leader, contests an Influence lead with Monuments and fortifies its own lead; the aggressor makes a leader its rival, breaks its pact with it and sabotages it (bots, `agent-io-schema.md` §7b) |
| An Influence lead ran its 100 ticks without any public notice | the lead emits `VictoryImminent` when it starts or changes hands (rule, 11 §6) |
| Raids were ordered on escorted routes (no-ops the raider could not see) | `sightedRoutes[].escorted` in the view; the aggressor raids a blockaded route only when it is not escorted |

### 10.2 `small-default` — 8 lineups x 5 seeds (40 matches, 4–6 bots)

"Ended by": `domination` (the primary condition, held for its 50 ticks), `prestige` (the alternate
Economic condition: the Influence target or the 100-tick lead), `last standing`, or `hard limit`
(tick 400, decided on score). "Systems held" is each seat's count at the end, then the active
systems of the map.

| match | ticks | ended by | winner(s) | eliminated | systems held / active | wealth/faction | peak stockpile | rejected/proposed |
|---|---|---|---|---|---|---|---|---|
| small-default SASA seed 7 | 129 | domination | A | 2 | S0 A20 S2 A0/22 | 18429 | 11976 | 0/768 |
| small-default SASA seed 99 | 276 | domination | A | 0 | S3 A13 S1 A2/19 | 10331 | 7800 | 0/1467 |
| small-default SASA seed 20260517 | 274 | prestige | A | 0 | S2 A7 S2 A8/19 | 9060 | 6000 | 0/1580 |
| small-default SASA seed 31337 | 229 | prestige | S | 1 | S0 A5 S6 A7/18 | 10701 | 4200 | 0/1232 |
| small-default SASA seed 424242 | 317 | domination | A | 1 | S0 A19 S2 A3/24 | 17994 | 11400 | 0/1788 |
| small-default ASAS seed 7 | 174 | domination | A | 0 | A3 S1 A15 S3/22 | 10504 | 8980 | 0/954 |
| small-default ASAS seed 99 | 377 | domination | A | 1 | A4 S0 A11 S4/19 | 13116 | 6600 | 0/1996 |
| small-default ASAS seed 20260517 | 230 | prestige | S | 1 | A0 S3 A10 S6/19 | 12219 | 6000 | 0/1178 |
| small-default ASAS seed 31337 | 273 | prestige | A | 1 | A6 S0 A9 S3/18 | 12039 | 6000 | 0/1576 |
| small-default ASAS seed 424242 | 250 | prestige | S | 0 | A4 S2 A13 S5/24 | 10429 | 7800 | 0/1316 |
| small-default SSSS seed 7 | 177 | prestige | S | 0 | S6 S7 S3 S6/22 | 10042 | 4211 | 0/913 |
| small-default SSSS seed 99 | 217 | prestige | S | 0 | S5 S5 S6 S3/19 | 9244 | 4530 | 0/1031 |
| small-default SSSS seed 20260517 | 202 | prestige | S | 0 | S2 S7 S4 S6/19 | 9631 | 4884 | 0/960 |
| small-default SSSS seed 31337 | 209 | prestige | S | 0 | S7 S2 S5 S4/18 | 8387 | 4718 | 0/1007 |
| small-default SSSS seed 424242 | 163 | prestige | S | 0 | S2 S8 S7 S7/24 | 10888 | 4797 | 0/842 |
| small-default AAAA seed 7 | 330 | prestige | A | 1 | A0 A10 A3 A9/22 | 15159 | 8970 | 0/1879 |
| small-default AAAA seed 99 | 292 | prestige | A | 0 | A3 A1 A9 A6/19 | 9063 | 6000 | 0/1692 |
| small-default AAAA seed 20260517 | 401 | hard limit | A | 0 | A6 A4 A4 A5/19 | 8918 | 4186 | 0/2475 |
| small-default AAAA seed 31337 | 253 | prestige | A | 1 | A2 A0 A6 A10/18 | 12591 | 6000 | 0/1563 |
| small-default AAAA seed 424242 | 174 | domination | A | 1 | A6 A0 A2 A16/24 | 14934 | 10784 | 0/1082 |
| small-default SSAA seed 7 | 179 | domination | A | 1 | S3 S0 A17 A2/22 | 13977 | 10584 | 0/1090 |
| small-default SSAA seed 99 | 123 | domination | A | 2 | S1 S0 A18 A0/19 | 17536 | 10775 | 0/726 |
| small-default SSAA seed 20260517 | 183 | domination | A | 0 | S3 S3 A1 A12/19 | 9910 | 7200 | 0/1042 |
| small-default SSAA seed 31337 | 131 | domination | A | 2 | S0 S0 A12 A6/18 | 16694 | 7179 | 0/863 |
| small-default SSAA seed 424242 | 175 | domination | A | 0 | S2 S3 A2 A17/24 | 11532 | 10180 | 0/1023 |
| small-default SASAS seed 7 | 131 | domination | A | 2 | S0 A18 S1 A0 S6/25 | 15190 | 10776 | 0/954 |
| small-default SASAS seed 99 | 132 | domination | SSS | 0 | S3 A4 S5 A1 S6/19 | 6047 | 3770 | 0/932 |
| small-default SASAS seed 20260517 | 227 | prestige | A | 1 | S2 A7 S0 A10 S2/21 | 9565 | 7179 | 0/1675 |
| small-default SASAS seed 31337 | 401 | hard limit | A | 1 | S0 A9 S1 A7 S4/21 | 10613 | 6168 | 0/2654 |
| small-default SASAS seed 424242 | 267 | prestige | S | 1 | S0 A10 S3 A13 S3/29 | 13961 | 7800 | 0/1865 |
| small-default AASSA seed 7 | 232 | prestige | A | 0 | A3 A6 S2 S3 A10/25 | 7782 | 6308 | 0/1805 |
| small-default AASSA seed 99 | 325 | prestige | A | 1 | A6 A0 S2 S2 A9/19 | 9405 | 6318 | 0/2063 |
| small-default AASSA seed 20260517 | 401 | hard limit | S | 0 | A4 A4 S4 S5 A4/21 | 7636 | 3678 | 0/2964 |
| small-default AASSA seed 31337 | 259 | domination | A | 2 | A4 A0 S0 S5 A12/21 | 13238 | 7200 | 0/1743 |
| small-default AASSA seed 424242 | 207 | prestige | S | 0 | A13 A2 S4 S8 A2/29 | 10291 | 7800 | 0/1486 |
| small-default SASASA seed 7 | 401 | hard limit | A | 1 | S0 A7 S3 A2 S3 A11/26 | 9838 | 7800 | 0/3172 |
| small-default SASASA seed 99 | 132 | domination | SSS | 0 | S3 A4 S5 A1 S3 A3/19 | 4610 | 3002 | 0/1085 |
| small-default SASASA seed 20260517 | 218 | prestige | A | 2 | S0 A7 S3 A0 S2 A13/25 | 12499 | 9330 | 0/1902 |
| small-default SASASA seed 31337 | 322 | prestige | A | 2 | S0 A0 S1 A9 S4 A11/25 | 12189 | 7200 | 0/2725 |
| small-default SASASA seed 424242 | 326 | prestige | A | 0 | S2 A8 S2 A5 S3 A12/32 | 11411 | 8310 | 0/2883 |

- **How matches end:** 36 of 40 (90 %) by a victory condition — 15 by domination, 21 on prestige —
  and 4 at the hard limit (stand-offs in which every hold is broken before it runs out). Before
  the bots knew about holds it was 38 of 40 (17 / 21 / 2); before the alternate condition, 16 of 40.
- **Match length:** min 123 / p25 175 / median 229 / p75 292 / max 401 (median 211 before the bots
  contested a leader). No match ends before tick 120: a domination share has to be held for 50
  ticks, and a home's militia stops the first corvette rush. The peaceful all-`S` lineups end on
  prestige between ticks 163 and 217 — earlier than before (209–306), because a builder that
  knows Influence wins raises Monuments.
- **Win share by bot kind** (a shared alliance win counts once per winner): `A` 27, `S` 17 (61 % /
  39 %; target: no kind above 65 %). All-`S` lineups are won on Influence. All-`A` lineups no
  longer end by domination as a rule (1 of 5; 3 on prestige, 1 at the limit): every aggressor
  turns on whoever holds the share, the hold is broken, and the match goes to the Influence
  lead. In mixed lineups either kind wins, by either condition; two five- and six-seat matches
  are shared wins of three allied builders.
- **Contested endings:** 217 `VictoryImminent` over 40 matches (49 before): a lead is announced
  each time it starts or changes hands, and it changes hands — 87 treaties are broken (17 before;
  the bots' one new reason to break a treaty is a pact with a faction on course to win) and 180
  wars are declared (123).
- **Economy:** mean final wealth per faction 4,610–18,429; peak single stockpile
  3,002–11,976. It grows through the match and is bounded by storage (no runaway).
- **Wars** are sustainable and costly: 3,631 battles and 2,803 captures over 40 matches against
  9,413 hulls ordered; 28 eliminations. A war nobody fights ends in a white peace after 40
  quiet ticks.
- **Rejections:** 0 of all proposed actions — the bots read the price list and never nag.

### 10.3 `large-persistent` — first 2,000 ticks of 6 matches

| match | ticks | ended by | winner(s) | eliminated | systems held / active | wealth/faction | peak stockpile | rejected/proposed |
|---|---|---|---|---|---|---|---|---|
| large-persistent SASA seed 7 | 2000 | tick budget |  | 0 | S3 A8 S5 A6/22 | 23116 | 49393 | 0/8798 |
| large-persistent SASA seed 99 | 2000 | tick budget |  | 1 | S0 A2 S6 A11/19 | 30944 | 59076 | 0/8394 |
| large-persistent SSAA seed 7 | 2000 | tick budget |  | 0 | S3 S7 A11 A1/22 | 28383 | 55423 | 0/8800 |
| large-persistent SSAA seed 99 | 2000 | tick budget |  | 1 | S0 S2 A5 A12/19 | 31409 | 44986 | 0/8986 |
| large-persistent SASASA seed 7 | 2000 | tick budget |  | 0 | S4 A5 S6 A6 S4 A1/26 | 21747 | 47320 | 0/13847 |
| large-persistent SASASA seed 99 | 2000 | tick budget |  | 1 | S1 A9 S4 A3 S2 A0/19 | 18507 | 79802 | 0/13335 |

None concludes in the window: the profile plays Survival to tick 5,000 by design, with no
alternate condition. Wealth per faction stays in the tens of thousands (storage 1,500 per system),
wars are rarer and slower (hulls take 8–30 ticks) and a war nobody fights for 400 ticks ends in a
200-tick ceasefire.

### 10.4 Event and action histograms

| Event | small (40 matches) | large (6 x 2,000 ticks) |
|---|---|---|
| `AllianceFormed` | 33 | 7 |
| `BattleResolved` | 3631 | 487 |
| `ColonyFounded` | 686 | 99 |
| `FactionEliminated` | 28 | 3 |
| `FirstContact` | 270 | 46 |
| `PlanetTerraformed` | 230 | 43 |
| `RouteBlockaded` | 159 | 24 |
| `RouteEstablished` | 243 | 39 |
| `RouteRaided` | 526 | 234 |
| `SystemCaptured` | 2803 | 394 |
| `TechUnlocked` | 1268 | 270 |
| `TradeCompleted` | 132 | 272 |
| `TreatyBroken` | 87 | 8 |
| `TreatySigned` | 382 | 62 |
| `VictoryAchieved` | 44 | 0 |
| `VictoryImminent` | 217 | 0 |
| `WarDeclared` | 180 | 26 |

| Action accepted | small | large |
|---|---|---|
| `AcceptTrade` | 132 | 272 |
| `AcceptTreaty` | 313 | 51 |
| `Attack` | 3501 | 484 |
| `Blockade` | 217 | 38 |
| `BreakTreaty` | 87 | 8 |
| `Build` | 16535 | 2786 |
| `BuildFleet` | 9413 | 1258 |
| `Colonize` | 756 | 106 |
| `DeclareWar` | 187 | 27 |
| `DeclineTrade` | 373 | 57 |
| `DeclineTreaty` | 1473 | 2908 |
| `DemandTribute` | 433 | 643 |
| `Espionage` | 955 | 922 |
| `EstablishRoute` | 247 | 41 |
| `Explore` | 270 | 46 |
| `Hold` | 18525 | 46529 |
| `MoveFleet` | 3058 | 683 |
| `PlaceOrder` | 65 | 33 |
| `ProposeTrade` | 506 | 329 |
| `ProposeTreaty` | 1913 | 2974 |
| `Raid` | 691 | 271 |
| `Research` | 1325 | 280 |
| `SendMessage` | 277 | 48 |
| `Terraform` | 231 | 46 |
| `Tribute` | 468 | 1320 |

All 17 event kinds occur. 25 of the 26 action types occur; the exception is `WithdrawTrade`: the
bots answer every offer on the tick after it is made, so none lingers to be withdrawn (the action
is covered by the engine tests). Raids ordered in the large profile fell from 1,633 to 271 for
234 `RouteRaided`: a raided route is escorted for `routes.raidCooldownTicks`, the view now says
so (`sightedRoutes[].escorted`) and the aggressor leaves an escorted route alone. The raids that
still take nothing are two raiders striking one route on the same tick, or a roll of zero.
`VictoryImminent` does not occur in the large profile's window: it plays Survival, which has no
hold, with no alternate.

### 10.5 Open balance questions

- Prestige still decides more small matches than domination (21 against 15). Leader denial did
  not even the split: it breaks domination holds more reliably than Influence leads (a share of
  the map can be retaken by any neighbour, while an Influence lead falls only to someone who
  out-earns the leader or takes its systems), so the dominations that were denied became prestige
  wins or stand-offs. Levers, none pulled here: a longer lead (`orTopForTicks`), a higher floor
  (`orTopMinShare`), or a shorter domination hold.
- The four matches at the hard limit are stand-offs between aggressors (two of them with builders
  in between): every hold is broken before it runs out. With denial this is by design more common
  than before (4 against 2); the hard limit decides them on score.
- A leader's change of hands is announced every time (217 `VictoryImminent` in 40 matches). A
  client that shows each as a headline will be noisy in a close finish; the frontend shows the
  running holds as meters and words the event by what the hold is about.
- The bots see who leads on Influence but not by how much (stockpiles are private): the builder
  contests a lead by building, blind to the gap. A public Influence ledger (like reputation)
  would let it decide whether the race can still be won; that is a fog-rule change, not made here.
- `combat.warExhaustionPerLoss` is still not accrued (§3.3); white peace is the only way a war
  ends without a Ceasefire or an elimination.
- The large profile was left on its numbers apart from the new rules (white peace, raid escorts,
  trade standing by size): its Influence rates and militia are the pre-pass ones.
