# Orchestrator test fixtures

## 1. JVM recordings — `*.jsonl.gz` (never edit by hand)

Seven complete bot-vs-bot matches recorded from the **original Java engine, galaxy generator and
orchestrator at git tag `java-parity`**, by `regen_java_reference.sh` compiling those sources together
with `OrchestratorReferenceDump.java`:

`galaxy2_scripted`, `galaxy2_scripted_vs_aggressive`, `galaxy3_scripted`, `frontier3_scripted`,
`frontier4_mixed`, `frontier3_mixed`, `duel_aggressive`.

Each file is gzip'd JSON lines:

- a **header** — profile name, tick budget, seats and bot kinds, the lane graph (`addLane` calls in
  order), the fog adjacency, and the initial state;
- one line **per tick** — the pre-tick state, each seat's view / response / plan memory, the
  validated batch, the resolved state hash and the public events;
- an **end** line — outcome, tick count, final state and its hash.

**The regen script cannot be re-run from a checkout of this branch**: it compiles the Java sources
under `backend/engine`, `backend/galaxy` and `backend/orchestrator`, which exist only at the
`java-parity` tag. To regenerate, check that tag out in a worktree, copy `OrchestratorReferenceDump.java`
and `regen_java_reference.sh` from here into the same directory there, and run
`JACKSON_LIB=/dir/with/jackson-2.x/jars ./regen_java_reference.sh` (JDK >= 21). The Java side is
frozen; there is rarely a reason to.

## 2. Rust-golden sidecars — `<name>.rust_golden.txt`

The bots, the validator and the resolver have deliberately changed since the Java engine (see
`docs/game-design/11-rust-port-rule-fixes.md`), so the Rust stack no longer plays the recorded
matches move for move. The recordings are kept as **inputs**; what those inputs produce *now* is
pinned in a plain-text sidecar per scenario:

```
tick <n> <sha256 of the resolved state> <digest of the validated batch> <digest of the events>
...
end <VICTORY|TICK_LIMIT> <sha256 of the final state>
```

The header comment of each sidecar records how far the JVM recording is still reproduced.

## 3. What `tests/jvm_parity.rs` checks against what

| Test | Input | Expected | Status |
|---|---|---|---|
| `views_match_the_jvm_on_every_recorded_state` | every recorded pre-tick state (1,032 ticks, 2,700+ views) | the JVM's view JSON | **JVM-exact**, once the fields appended since (`atWarWith`, `self.techResearching`, `laneNeighbours`, `hasActiveShipyard`, `buildings`, on own planets `biome` / `hasTerraformer`, and `surveyed` on neighbours) are set aside. The other appended sections (`shipBuilds`, `routes`, `tradeOffers`, `rules`, ...) are written only when non-empty, and are empty for every recorded state built without a profile |
| `recorded_states_hash_to_the_jvm_witnesses` | every recorded state | the JVM's state hashes | **JVM-exact** (state model, canonical form, hashing) |
| `rust_built_scenarios_equal_the_jvm_built_ones` (`tests/matches.rs`) | the Rust scenario builders | the recorded initial states, lanes and adjacency | **JVM-exact** (galaxy generation, promotion) |
| `headless_matches_reproduce_the_golden_matches_end_to_end` | the header of each recording | the sidecar | Rust-golden |
| `the_tick_orchestrator_reproduces_the_golden_matches` | the same, through the async four-phase tick with 0–2 negotiation rounds | the sidecar | Rust-golden |
| `bots_restored_from_a_snapshot_continue_identically` | the recorded states | the un-restarted bots | self-consistency |

### Why every match diverges at tick 0

All seven sidecars differ from the JVM on the very first tick, in the **batch**: the bots were
rewritten (item 15 of the fix pass). The Java bots submitted one action per tick — and, against the
fixed engine, mostly actions it rejects or ignores. The Rust bots open with a build, a fleet move or
colonisation, a research order and a non-aggression proposal. Nothing later can coincide once the
first batch differs.

| Fixture | JVM | Rust | Note |
|---|---|---|---|
| `galaxy2_scripted` | 160 ticks, tick limit | 160 ticks, tick limit | first divergence tick 0 (batch, state hash) |
| `galaxy2_scripted_vs_aggressive` | 160, tick limit | **22 ticks, victory** | tick 0; the aggressor researches its doctrine, builds corvettes in its yard and takes the (barely populated) rival home, last-stand militia included: last faction standing |
| `galaxy3_scripted` | 200, tick limit | 200, tick limit | tick 0 (batch, state hash) |
| `frontier3_scripted` | 180, tick limit | **97 ticks, victory** | tick 0; three peaceful seats: nobody dominates, the match is decided by the profile's alternate condition (`victory.alternate`, Influence) |
| `frontier4_mixed` | 180, tick limit | **171 ticks, victory** | tick 0; a victory condition is met nine ticks before the budget |
| `frontier3_mixed` | 150, tick limit | **130 ticks, victory** | tick 0; the bots expand and fight; a victory condition is met and held before the budget |
| `duel_aggressive` | 2, victory | **30 ticks, tick limit** | tick 0; the victim's population defends its home (`combat.militiaDefensePerPop`), and as its **last** system with `combat.lastStandMilitiaMod` times the militia: the 12 corvettes do not assault within the recorded budget (`tests/matches.rs` plays the same duel with and without the last stand) |

The recorded scenarios start every faction with 5,000 of each resource (the JVM test fixture), far
above the profile's `progression.starterStockpile`, on maps built by the JVM test builders
(`tests/common/scenarios.rs`), not by the server. Matches as the server creates them — the real
bootstrap (`stellar_orchestrator::bootstrap`), the real starting position — are measured by
`tests/balance_sim.rs` (game-design 08, "Measured balance"). Every recording names the
shipped `small-default` profile, so a balance pass that changes its numbers can move the sidecars
(the last one moved all seven: the seat-discounted domination share, the last-stand militia, the
Influence target 1,500 → 1,000 with slower Monument/treaty/trade Influence, and the bots' economy-first
build order, counter-attack and Monument play — game-design 08, "Measured balance").

The bots now read the price list the runner and the tick orchestrator put in their view
(`WorldViewBuilder::build_with_profile`) and play the full rule set: paid colonies, hulls built over
time, routes, trade offers and market orders, terraforming, Research Labs, wars fought only by fleets
that can capture and outgun the target's militia.

## 4. Re-blessing

After an intended change to the bots, the fog builder, the validator or the resolver:

```
cd backend
BLESS=1 cargo test -p stellar-orchestrator --test jvm_parity -- --nocapture \
    headless_matches_reproduce_the_golden_matches_end_to_end
git diff --stat crates/orchestrator/tests/fixtures
cargo test -p stellar-orchestrator      # without BLESS: everything must pass
```

`BLESS=1` rewrites only the `*.rust_golden.txt` sidecars and prints one line per fixture ("N of M JVM
ticks reproduced exactly; first divergence: …"). Run only the one test when blessing: the
tick-orchestrator test reads the same sidecars and must not race the rewrite. Review the diff: a
change you cannot explain by what you just did is a regression, not something to bless.

## 5. Not a fixture, but related

`tests/long_match.rs` runs 4-bot matches on `small-default` past the hard tick limit and asserts a
healthy event mix, that every milestone event is unique, that the bots are almost never rejected by
the validator, and that the match ends. Run it with `--nocapture` to print the event and action
histograms.
