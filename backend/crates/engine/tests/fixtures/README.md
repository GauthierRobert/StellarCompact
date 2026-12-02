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
| `validator_reference.rust_golden.tsv` | individual verdicts of `validator_reference.tsv` | only the cases whose verdict changed: 595 of 18,095. The other 17,500 are still checked against the JVM, byte for byte |
| `resolver_replay_reference.rust_golden.txt` | `resolver_replay_reference.txt` | per-tick hashes and events of the golden replay scenario (seed and flipped-seed runs) |
| `resolver_differential_<name>.rust_golden.jsonl` | the outputs of `resolver_differential_<name>.jsonl` | per-tick state hash, events and per-step digests from the first diverging tick on. The recorded batches are still the input |

A test never falls back silently: a case is compared with the sidecar if the sidecar has it, with the
JVM recording otherwise, and a sidecar entry that merely repeats the JVM value fails the test as stale.

### What is still JVM-exact

- Everything in `java_reference.txt`: RNG, salts, canonical serialisation, hashing, parsing, Kardashev
  maths, the fixture states. The one exception is the **balance-profile hashes** — the `gas` →
  `gasGiant` key rename changes the canonical form of both shipped profiles, so
  `tests/balance_profile.rs` pins the new hashes. The differential fixtures embed the *old* profile
  text; the tests migrate that one key when loading it (the files themselves are untouched).
- 17,500 of 18,095 validator verdicts.
- The resolver: tick 0 of the golden replay; tick 0 of `small`. Every later tick differs: once a fix
  has changed the state, the hash of every following tick differs too, whatever that tick does.

### Why each sidecar differs (first divergence)

| Fixture | JVM-exact ticks | First divergence | Fix that explains it |
|---|---|---|---|
| golden replay (both seeds) | 1 of 14 | tick 1, state hash | closed market orders are pruned; later: `FactionEliminated` once instead of every tick; the capital assault needs the fleet in range (the scenario script moves it up first) |
| `small` | 1 of 200 | tick 1, state hash only (no event or per-step digest differs) | the state-bounding sweeps of the tick wrapper: closed orders, ended treaties, empty fleets |
| `large` | 0 of 200 | tick 0, espionage step + events + hash | espionage cost must be affordable; loot is a capped transfer; out-of-range strikes are dropped |
| `skirmish` | 0 of 200 | tick 0, events | `Colonize` by a fleet that is not there no longer announces a colony |
| `famine` | 0 of 200 | tick 0, state hash only | the same sweeps (attrition empties fleets from the first tick) |
| validator | 17,500 of 18,095 | — | by action: `Research` 81, `ProposeTrade` 72, `BuildFleet` 193, `Colonize` 133, `DemandTribute` 36, `Tribute` 36, `MoveFleet` 12, `DeclareWar` 9, `WithdrawTrade` 6, `AcceptTreaty` 4, `Explore` 3, `ProposeTreaty` 3, `AcceptTrade` 2, `DeclineTrade` 2, kinetic range 3 |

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
