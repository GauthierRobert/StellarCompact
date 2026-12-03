# Engine test fixtures

Two kinds of file live here. Know which is which before you touch one.

## 1. JVM recordings — never edit by hand

These were produced by the **original Java engine at git tag `java-parity`**, by compiling it together
with the `*Dump.java` files in this directory:

| File | Written by | Read by |
|---|---|---|
| `java_reference.txt` | `regen_java_reference.sh` → `JavaReferenceDump.java`, `ValidationFixturesDump.java`, `ResolveFixturesDump.java` | unit tests that embed its values (RNG streams, canonical forms, hashes, fixture states); `tests/data/*` are its `STATE_JSON` / `STATE_CANON` / `RESP_JSON` lines |
| `validator_reference.tsv` | `regen_java_reference.sh` → `ValidatorReferenceDump.java` | `tests/validation_reference.rs` — 18,095 `(state, actor, profile, lanes, action) → verdict` cases |
| `resolver_replay_reference.txt` | `regen_resolver_reference.sh` → `ResolverReferenceDump.java`, `ReplayScenarioAccess.java` | `tests/resolver_reference.rs` — the 14-tick golden replay scenario, per-tick hashes and events |
| `resolver_differential_{small,large,skirmish,famine}.jsonl` | `regen_resolver_reference.sh` → `ResolverReferenceDump.java` | `tests/resolver_reference.rs` and `tests/resolve_fuzz.rs` — four generated 200-tick matches: initial state, lanes, per-tick batches, hashes, events and per-step digests |

**The regen scripts cannot be re-run from a checkout of this branch.** They compile the Java sources
under `backend/engine` (and, for the orchestrator, `backend/galaxy` and `backend/orchestrator`),
which exist only at the `java-parity` tag. To regenerate a recording:

```
git worktree add ../java-parity java-parity
# copy this directory's *Dump.java and regen_*.sh over the ones in that worktree, then
JACKSON_LIB=/dir/with/jackson-2.x/jars ./regen_java_reference.sh      # needs a JDK >= 21
JACKSON_LIB=/dir/with/jackson-2.x/jars ./regen_resolver_reference.sh
```

There is rarely a reason to. The Java engine is frozen; these files are its last word.

## 2. Rust-golden sidecars — `*.rust_golden.*`

The Rust engine deliberately differs from the Java engine in the places listed in
`docs/game-design/11-rust-port-rule-fixes.md`. Where a fix changes what a recorded case produces, the
JVM file is **kept as the input** (states, lanes, batches, actions) and the expected **output** moves
into a sidecar:

| Sidecar | Overrides | Contents |
|---|---|---|
| `validator_reference.rust_golden.tsv` | individual verdicts of `validator_reference.tsv` | only the cases whose verdict changed: 6,405 of 18,095. The other 11,690 are still checked against the JVM, byte for byte |
| `resolver_replay_reference.rust_golden.txt` | `resolver_replay_reference.txt` | per-tick hashes and events of the golden replay scenario (seed and flipped-seed runs) |
| `resolver_differential_<name>.rust_golden.jsonl` | the outputs of `resolver_differential_<name>.jsonl` | per-tick state hash, events and per-step digests from the first diverging tick on. The recorded batches are still the input |

A test never falls back silently: a case is compared with the sidecar if the sidecar has it, with the
JVM recording otherwise, and a sidecar entry that merely repeats the JVM value fails the test as stale.

### What is still JVM-exact

- Everything in `java_reference.txt`: RNG, salts, canonical serialisation, hashing, parsing, Kardashev
  maths, the fixture *states*. The exception is every **balance-profile hash** (the shipped profiles
  in `tests/balance_profile.rs`, the testkit profiles in `tests/testkit_parity.rs`): a profile's
  canonical record now carries the groups and knobs of the mechanics completed in Rust (`shipyard`,
  `trade`, `routes`, `colonisation`, capture strength, militia, hold timers, ...) and the shipped
  numbers went through a balance pass, so those pins are Rust-golden. The differential fixtures embed
  the *old* profile text; the tests migrate the `gas` → `gasGiant` key when loading it and every
  group the text lacks takes its documented default (the files themselves are untouched).
- 11,690 of 18,095 validator verdicts.
- The resolver: nothing after the initial state. With the mechanics of
  `docs/game-design/11-rust-port-rule-fixes.md` §6 the very first tick differs (population growth has
  a floor, ships are built in the yard instead of appearing, routes pay, holds are timed), and once
  a state differs the hash of every following tick differs too, whatever that tick does.

### Why each sidecar differs (first divergence)

| Fixture | JVM-exact ticks | First divergence | What explains it |
|---|---|---|---|
| golden replay (both seeds) | 0 of 14 | tick 0, state hash | the scenario script itself was adapted (the route is founded between owned, lane-joined systems; raid and blockade follow it); then: closed orders pruned, `FactionEliminated` once, strikes need range, routes pay |
| `small` | 0 of 200 | tick 0: development, economy, WONDER sub-step, state hash | `BuildFleet` queues a hull instead of doing nothing; the population growth floor; the wonder hold timer |
| `large` | 0 of 200 | tick 0: espionage, interdiction, development, economy, events, hash | espionage must be affordable and loot is a capped transfer; a blockade needs a route in range and announces itself; hulls are built; growth floor |
| `skirmish` | 0 of 200 | tick 0: development, economy, events, hash | `Colonize` needs the fleet there and the colony cost; hulls are built; growth floor |
| `famine` | 0 of 200 | tick 0: development, economy, WONDER/ASCENSION sub-steps, hash | seeded attrition rounding; the hold timers; the state-bounding sweeps |
| validator | 11,690 of 18,095 | — | 5,616 by the no-existence-oracle rule (below); the other 790 by action: `ProposeTrade` 218, `BuildFleet` 193, `Colonize` 133, `Research` 81, `DemandTribute` 36, `Tribute` 36, `EstablishRoute` 36, `MoveFleet` 12, `DeclareWar` 9, `Build` 7, `Terraform` 6, `WithdrawTrade` 6, `AcceptTreaty` 4, `Explore` 3, `ProposeTreaty` 3, `AcceptTrade` 2, `DeclineTrade` 2, kinetic range 3 |

**No existence oracle (5,616 verdicts, 5,615 of them new overrides).** A rejection must not tell a
rival's hidden object from a missing one (`docs/specs/agent-io-schema.md` §4), so the JVM's pair of
answers — `TARGET_UNKNOWN` "does not exist" / `NOT_OWNED` "is not yours" — became one `NOT_OWNED`
verdict with one message. The matrix names a rival's or a ghost fleet in a great many cases, hence
the count: acting fleet of `MoveFleet` 3,332, `Colonize` 616, `Attack` 601, `Blockade` 510, `Raid`
174; treaty references 144; offers answered 136 and withdrawn 67; and 36 `Attack`s on a fleet out of
the attacker's reach, now `TARGET_UNKNOWN` whatever the diplomacy (one of them was already an
override). Only the reason code and/or message moved in these cases — none became valid, none
stopped being rejected. Regression: `tests/validation_no_existence_oracle.rs`.

The verdicts that moved with the completed mechanics: `ProposeTrade` (an offer may not carry
Influence, must be a real exchange and must not duplicate an open one), `EstablishRoute` (a lane, an
owned end, a free slot, a sane volume and the setup cost — no recorded case meets them all, see the
note in `tests/validation_reference.rs`), `Build` (the Terraformer is gated by `terraformingI`),
`Terraform` (needs a finished, idle Terraformer and a rung left on the ladder) and `BuildFleet`
(queue room, the fleet cap and the hull's cost). `PlaceOrder` did not exist in the JVM engine and is
not in the matrix at all.

Event totals over the 200-tick matches fell from 1,238–2,119 (JVM) to 132–292: most JVM events were
interception battles re-fought against fleets with no ships, `FactionEliminated` repeated every tick,
`ColonyFounded` from the stub, and strikes from across the map.

### Re-blessing

After an intended behaviour change, regenerate the sidecars and **review the diff**:

```
cd backend
BLESS=1 cargo test -p stellar-engine --test validation_reference
BLESS=1 cargo test -p stellar-engine --test resolver_reference -- --nocapture
git diff --stat crates/engine/tests/fixtures
cargo test -p stellar-engine          # without BLESS: everything must pass
```

`BLESS=1` rewrites only `*.rust_golden.*`, never a JVM recording, and prints per fixture how many
cases or ticks are still JVM-exact and where the first divergence is. A diff you cannot explain by
the change you just made is a regression, not something to bless.
