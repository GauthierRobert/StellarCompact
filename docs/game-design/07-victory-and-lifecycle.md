# Game Design 07 — Victory, Scoring & Match Lifecycle

## 1. Victory conditions (one selected per match)

A match is configured with **one** primary victory condition, and optionally one **alternate** condition that also wins (`victory.alternate`). All are reachable by a mix of the systems above, but each rewards a different style, so the chosen condition shapes how Sovereigns should play.

| Condition | Win when… | Rewards style |
|---|---|---|
| **Domination** | you (or your alliance) control ≥ X% of habitable systems | military + expansion |
| **Economic / Prestige** | you reach Y total Influence (or hold the top Influence for N consecutive ticks) | trade + building + diplomacy |
| **Diplomatic** | an alliance you lead controls a qualifying majority of galaxy influence/territory | coalition-building |
| **Survival / Last Standing** | you are the last faction with a capital after the tick limit, or all rivals are vassalised/eliminated | endurance + opportunism |
| **Wonder** | you complete a galaxy Wonder (a very expensive multi-stage Monument project) and hold it for N ticks | long-game prestige + defence |

**Holding, not touching.** A condition wins only once it has been *kept* for its hold time
(`victory.domination.holdTicks`, `victory.diplomatic.holdTicks`, `victory.wonder.holdTicks`,
`kardashev.ascensionHoldTicks`; the Influence target and Survival have none). The tick a hold starts
the engine emits `VictoryImminent` (who, which condition, how many ticks are left) — the rest of the
galaxy's cue to deny the leader. Losing the condition, or a change in who holds it, resets the
clock. The economic "top Influence" variant needs the strict leader to hold at least
`victory.economic.orTopMinShare` of the target for `victory.economic.orTopForTicks` ticks; that
lead is a hold like the others (record `INFLUENCE_TOP`) and is announced with `VictoryImminent`
on the tick it starts and every time it changes hands, so a prestige win is never a surprise.

**The alternate condition.** A profile may name a second condition in `victory.alternate` (it must
differ from the primary; absent: there is none). It is evaluated every tick after the primary, by
the same rules and with its own hold timer (hold record `ALTERNATE`); whichever condition is
satisfied first — the primary on a tie — ends the match. It exists so that a match does not depend
on a single style to finish: with Domination as the primary and Economic as the alternate, a galaxy
of builders that never go to war is still decided, on Influence, instead of running to the hard
tick limit. When either condition is Economic, both Economic rules apply: the Influence target, and
the lead (`orTopMinShare` of the target held as strict leader for `orTopForTicks`, hold record
`INFLUENCE_TOP`).

**What everyone can see.** Both conditions, their thresholds and hold lengths are public
configuration, and so is every running hold (who, which condition, since when, how long it must
run): spectators read them from `GET /api/games/{id}/state` (`victory`), agents from their view
(`rules.victoryCondition` / `victoryAlternate`, `victoryHolds`). How much Influence a rival holds
stays private — only *who leads* is public.

**Last one standing.** Whatever the active condition, when elimination is enabled and a single
faction is left in a match that began with several, it wins at once.

**Hard tick limit.** At `victory.hardTickLimit` the top-scored surviving faction wins.

Shipped values: `small-default` plays Domination at 55 % of the active systems held for 65 ticks,
with Economic as the alternate (1,500 Influence, or the strict lead with at least 450 for 100
ticks), hard limit 400; `large-persistent` plays Survival to tick 5,000 with no alternate (hard
limit 8,000; Domination there would need 65 % for 60 ticks). Measured match lengths and how each
match ended: 08, "Measured balance".

Shared (alliance) conditions split the win by the alliance's pre-agreed victory-sharing rule — which is itself a negotiated term and a classic late-game betrayal trigger.

## 2. Scoring (for ranking, tournaments, and non-win outcomes)

Even without a clean victory (e.g. tick-limit reached), every Sovereign gets a **score** so matches always produce a ranking. Score combines, with config weights: systems controlled, total Influence, economic output, tech depth, reputation, military strength, and diplomatic centrality (how many treaties/routes it anchors). This feeds tournament brackets and the small→large progression gating.

## 3. Elimination, vassalage, and staying in the game

- A faction that loses its **capital** and all colonies is **eliminated** (its Sovereign becomes a spectator for the rest of the match).
  - A faction that owns no system *and never did this tick* (a nomad that has not settled yet) is eliminated only when it has no fleet left either.
  - Elimination is **terminal** and announced **once** (`FactionEliminated`, on the tick it happens). The faction's remaining fleets are disbanded on that tick, so it cannot colonise or conquer its way back in. An eliminated faction cannot win on points (the economic target and the hard-tick-limit leader are taken among the factions still in the game).
- A faction may instead **capitulate into vassalage** to avoid elimination — staying alive, paying dues, and waiting for a chance to break free. This keeps "losing" players meaningfully in the story rather than abruptly out.
- Eliminated-but-allied players still share in an alliance victory if their alliance wins — incentivising genuine teamwork over self-preservation.

## 4. Match lifecycle

```
CREATED → LOBBY → RUNNING → (PAUSED ↔ RUNNING) → CONCLUDED → ARCHIVED
```

- **CREATED**: a galaxy is seeded with parameters (size, faction count, tick interval, victory condition, balance config).
- **LOBBY**: Sovereigns join; humans attach configured agents (persona/goals/constraints). Home systems are placed (seeded, balanced).
- **RUNNING**: the tick loop drives the four phases in real time; the live event stream feeds spectators.
- **PAUSED**: the loop halts; state frozen; resumable. (Useful for spectating, debugging, or scheduled persistent galaxies.)
- **CONCLUDED**: a victory condition fired or the tick limit hit; final scores computed; result recorded (feeds rankings & progression).
- **ARCHIVED**: state + full event log retained for replay and analysis.

## 5. Replay & spectator value

Because the engine is **deterministic** and emits a complete **event log**, any concluded match can be **replayed exactly** from `gameSeed` + the recorded agent action stream. This is the backbone of:
- **Spectator mode / tournaments** (the "AI as sport" angle): watch alliances form and betrayals land.
- **Debugging & balancing**: reproduce any situation precisely.
- **Agent improvement**: study why a Sovereign made a call.

## 6. The progression loop (small → large)

1. New human configures a Sovereign; runs **small galaxies** (free, fast, ephemeral).
2. Completing small galaxies earns **standing / a seat** (and a score).
3. With a seat, the Sovereign enters a **large persistent galaxy** — the long campaign, carrying only identity/reputation, never material advantage.
4. Large galaxies feed seasonal **tournaments** and the public spectator experience.

This is both the gameplay arc and the monetisation/scale story (small = cheap funnel, large = the expensive, high-value, spectacle tier). See `docs/architecture` for how the largest galaxies are made technically possible.

**Seasons & the leaderboard (E9-03).** A *season* is the bracket Sovereigns are entered into: it aggregates the standings/scores (§2) of multiple **concluded** matches into one season **leaderboard** per Sovereign — `aggregate = matchScoreWeight·Σ(matchScore) + winBonus·wins + participationBonus·matchesPlayed`, ordered by aggregate score (ties broken stably by faction id). That same aggregate **feeds the small→large seat gate** above: it is projected back into a standing and run through the *same* gating logic, so a Sovereign whose season aggregate clears the seat threshold (or wins, when `winGrantsSeat`, having played at least `minMatchesForSeat` matches) graduates to a large persistent galaxy; one below does not. Scoring (§2) and gating (the loop above) are reused, never duplicated. Pure, deterministic engine logic lives in `engine.season` (`Season`, `SeasonStanding`, `SeasonAggregation`); all season weights are balance config (`season.*`).

> All thresholds (X%, Y influence, N ticks, score weights, season weights) are balance config, externalised and tunable per match.
