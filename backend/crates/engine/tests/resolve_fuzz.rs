//! Fuzz-style property tests of the validator + resolver pipeline.
//!
//! Seeded random action batches (ids drawn from the state plus a few that do
//! not exist; numbers drawn from sane values plus NaN, infinities, negatives
//! and extremes) are run for thousands of ticks on several fixture worlds —
//! the golden replay world and the four recorded differential worlds. The
//! generator is the engine's own [`DeterministicRng`], so a failure reproduces
//! from the world name and tick alone.
//!
//! Properties, after every tick:
//!
//! * no panic;
//! * `GameState::validate_strict()` holds (finite, non-negative stockpiles,
//!   finite reputation, no ship-less fleets, ...);
//! * the state stays bounded (fleets, orders, treaties, wars, maps);
//! * resources are conserved: per faction the settled stockpile is exactly
//!   `max(0, before + credited - escrowed)`, nothing is created by movements
//!   between factions, and only upkeep can go unpaid;
//! * milestone events are unique (one elimination per elimination, one
//!   colony per system, one alliance per pair, one victory announcement);
//! * replaying the recorded validated batches from the initial state
//!   reproduces every state hash.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use stellar_engine::action::{Action, AttackTarget, BlockadeTarget, EspionageOperation};
use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::{canonical, sha256_hex};
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, Resolver, SubmittedAction, victory};
use stellar_engine::rng::{DeterministicRng, SaltDomain, rng};
use stellar_engine::state::{
    BuildingType, FactionId, FleetId, GameState, GameStatus, MarketOrderId, MarketSide,
    PhysicalResource, PlanetId, ResourceBundle, RouteId, RouteKind, SystemId, TechId, TreatyId,
    TreatyType,
};
use stellar_engine::testkit::replay;
use stellar_engine::validation::validator::validate;

/// Ticks per world in the validated runs (5 worlds: 2,500 ticks in all).
const TICKS: usize = 500;
/// Ticks per world in the unvalidated runs.
const RAW_TICKS: usize = 150;

struct World {
    name: &'static str,
    state: GameState,
    lanes: LaneNetwork,
    profile: BalanceProfile,
    seed: i64,
}

fn differential_world(name: &'static str, jsonl: &str) -> World {
    let header: Value = serde_json::from_str(jsonl.lines().next().unwrap()).unwrap();
    let profile_json = header["profileJson"]
        .as_str()
        .unwrap()
        .replace("\"gas\":", "\"gasGiant\":");
    let mut builder = LaneNetwork::builder();
    for lane in header["lanes"].as_array().unwrap() {
        builder = builder
            .add_lane(
                SystemId::new(lane[0].as_str().unwrap()),
                SystemId::new(lane[1].as_str().unwrap()),
                i32::try_from(lane[2].as_i64().unwrap()).unwrap(),
            )
            .unwrap();
    }
    World {
        name,
        state: serde_json::from_value(header["state"].clone()).unwrap(),
        lanes: builder.build(),
        profile: BalanceProfile::from_json(&profile_json).unwrap(),
        seed: header["seed"].as_i64().unwrap(),
    }
}

fn worlds() -> Vec<World> {
    vec![
        World {
            name: "replay",
            state: replay::initial_state(),
            lanes: replay::lanes(),
            profile: replay::profile(),
            seed: replay::SEED,
        },
        differential_world(
            "small",
            include_str!("fixtures/resolver_differential_small.jsonl"),
        ),
        differential_world(
            "large",
            include_str!("fixtures/resolver_differential_large.jsonl"),
        ),
        differential_world(
            "skirmish",
            include_str!("fixtures/resolver_differential_skirmish.jsonl"),
        ),
        differential_world(
            "famine",
            include_str!("fixtures/resolver_differential_famine.jsonl"),
        ),
    ]
}

// ===== the generator =====

struct Gen<'a> {
    rng: DeterministicRng,
    state: &'a GameState,
    lanes: &'a LaneNetwork,
    profile: &'a BalanceProfile,
}

impl Gen<'_> {
    fn below(&mut self, n: usize) -> usize {
        let bound = i32::try_from(n.max(1)).unwrap();
        usize::try_from(self.rng.next_int_below(bound).unwrap()).unwrap()
    }

    fn chance(&mut self, p: f64) -> bool {
        self.rng.next_double() < p
    }

    /// One of `items`, or `ghost` now and then (and always when empty).
    fn pick<T: Clone>(&mut self, items: &[T], ghost: T) -> T {
        if items.is_empty() || self.chance(0.04) {
            ghost
        } else {
            items[self.below(items.len())].clone()
        }
    }

    fn faction(&mut self) -> FactionId {
        let ids: Vec<FactionId> = self.state.factions.keys().cloned().collect();
        self.pick(&ids, FactionId::new("ghost-faction"))
    }

    fn system(&mut self) -> SystemId {
        let ids: Vec<SystemId> = self.state.systems.keys().cloned().collect();
        self.pick(&ids, SystemId::new("ghost-system"))
    }

    fn fleet(&mut self) -> FleetId {
        let ids: Vec<FleetId> = self.state.fleets.keys().cloned().collect();
        self.pick(&ids, FleetId::new("ghost-fleet"))
    }

    /// A fleet of `actor` when it has one (most of the time).
    fn fleet_of(&mut self, actor: &FactionId) -> FleetId {
        let own: Vec<FleetId> = self
            .state
            .fleets
            .values()
            .filter(|f| f.owner == *actor)
            .map(|f| f.id.clone())
            .collect();
        if own.is_empty() || self.chance(0.15) {
            self.fleet()
        } else {
            own[self.below(own.len())].clone()
        }
    }

    fn planet(&mut self) -> PlanetId {
        let ids: Vec<PlanetId> = self
            .state
            .systems
            .values()
            .flat_map(|s| s.planets.iter().map(|p| p.id.clone()))
            .collect();
        self.pick(&ids, PlanetId::new("ghost-planet"))
    }

    fn route(&mut self) -> RouteId {
        let ids: Vec<RouteId> = self.state.routes.keys().cloned().collect();
        self.pick(&ids, RouteId::new("ghost-route"))
    }

    fn treaty(&mut self) -> TreatyId {
        let ids: Vec<TreatyId> = self.state.treaties.keys().cloned().collect();
        self.pick(&ids, TreatyId::new("ghost-treaty"))
    }

    fn offer(&mut self) -> MarketOrderId {
        let ids: Vec<MarketOrderId> = self
            .state
            .market_orders
            .keys()
            .chain(self.state.trade_offers.keys())
            .cloned()
            .collect();
        self.pick(&ids, MarketOrderId::new("ghost-offer"))
    }

    fn tech(&mut self) -> TechId {
        let ids: Vec<TechId> = self
            .profile
            .tech
            .costs
            .keys()
            .map(|k| TechId::new(k.as_str()))
            .collect();
        self.pick(&ids, TechId::new("ghostTech"))
    }

    /// A number an agent might send: usually sane, sometimes hostile.
    fn amount(&mut self) -> f64 {
        match self.below(40) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => f64::NEG_INFINITY,
            3 => -self.rng.next_double() * 100.0,
            4 => f64::MAX,
            5 => f64::MIN_POSITIVE,
            6 => -0.0,
            7 => 1.0e300,
            8..=14 => 0.0,
            _ => self.rng.next_double() * 60.0,
        }
    }

    fn bundle(&mut self) -> ResourceBundle {
        if self.chance(0.5) {
            // One component, the common shape.
            let v = self.amount();
            match self.below(5) {
                0 => ResourceBundle::new(v, 0.0, 0.0, 0.0, 0.0),
                1 => ResourceBundle::new(0.0, v, 0.0, 0.0, 0.0),
                2 => ResourceBundle::new(0.0, 0.0, v, 0.0, 0.0),
                3 => ResourceBundle::new(0.0, 0.0, 0.0, v, 0.0),
                _ => ResourceBundle::new(0.0, 0.0, 0.0, 0.0, v),
            }
        } else {
            ResourceBundle::new(
                self.amount(),
                self.amount(),
                self.amount(),
                self.amount(),
                self.amount(),
            )
        }
    }

    fn small_int(&mut self) -> i32 {
        match self.below(12) {
            0 => i32::MIN,
            1 => i32::MAX,
            2 => -1,
            3 => 0,
            _ => i32::try_from(self.below(8)).unwrap(),
        }
    }

    /// A lane walk from `origin` (usually), or junk.
    fn path_from(&mut self, origin: Option<&SystemId>) -> Vec<SystemId> {
        let mut path = Vec::new();
        if let Some(origin) = origin
            && !self.chance(0.1)
        {
            let mut at = origin.clone();
            for _ in 0..=self.below(3) {
                let next: Vec<SystemId> = self.lanes.neighbours(&at).cloned().collect();
                if next.is_empty() {
                    break;
                }
                at = next[self.below(next.len())].clone();
                path.push(at.clone());
            }
        } else {
            for _ in 0..self.below(60) {
                path.push(self.system());
            }
        }
        path
    }

    fn action(&mut self, actor: &FactionId) -> Action {
        match self.below(28) {
            0 => Action::Explore {
                target_system: self.system(),
            },
            1 | 2 => {
                // Usually a planet where the chosen fleet is, so that some
                // attempts are actually well-formed.
                let via_fleet = self.fleet_of(actor);
                let here: Vec<PlanetId> = self
                    .state
                    .fleets
                    .get(&via_fleet)
                    .and_then(|f| f.location.as_ref())
                    .and_then(|at| self.state.systems.get(at))
                    .map(|s| s.planets.iter().map(|p| p.id.clone()).collect())
                    .unwrap_or_default();
                let planet = if here.is_empty() || self.chance(0.2) {
                    self.planet()
                } else {
                    here[self.below(here.len())].clone()
                };
                Action::Colonize { planet, via_fleet }
            }
            3 | 4 => Action::Build {
                planet: self.planet(),
                slot: self.small_int(),
                building_type: {
                    let all = BuildingType::ALL;
                    all[self.below(all.len())]
                },
            },
            5 => Action::Research {
                tech_id: self.tech(),
            },
            6 => Action::Terraform {
                planet: self.planet(),
            },
            7 => Action::BuildFleet {
                system: self.system(),
                ship_spec: self.pick(
                    &["scout", "corvette", "cruiser", "capital", "freighter"].map(str::to_owned),
                    "deathStar".to_owned(),
                ),
            },
            8..=10 => {
                let fleet = self.fleet_of(actor);
                let origin = self
                    .state
                    .fleets
                    .get(&fleet)
                    .and_then(|f| f.location.clone());
                let path = self.path_from(origin.as_ref());
                let destination = match path.last() {
                    Some(last) if !self.chance(0.05) => last.clone(),
                    _ => self.system(),
                };
                Action::MoveFleet {
                    fleet,
                    path,
                    destination,
                }
            }
            11 => Action::EstablishRoute {
                system_a: self.system(),
                system_b: self.system(),
                kind: RouteKind::Commercial,
                resources: (0..self.below(3))
                    .map(|_| PhysicalResource::ALL[self.below(4)])
                    .collect(),
                // Usually a volume a route may carry, sometimes anything.
                volume: if self.chance(0.7) {
                    1.0 + self.rng.next_double() * 8.0
                } else {
                    self.amount()
                },
            },
            26 | 27 => Action::PlaceOrder {
                hub: self.system(),
                side: if self.chance(0.5) {
                    MarketSide::Buy
                } else {
                    MarketSide::Sell
                },
                resource: PhysicalResource::ALL[self.below(4)],
                quantity: self.amount(),
                price: if self.chance(0.8) {
                    self.rng.next_double() * 3.0
                } else {
                    self.amount()
                },
                expires_in: self.chance(0.5).then(|| self.small_int()),
            },
            12 => Action::SendMessage {
                to: self.faction(),
                text: "x".repeat(self.below(5000)),
            },
            13 => Action::ProposeTrade {
                to: self.faction(),
                give: self.bundle(),
                receive: self.bundle(),
                expires_in: self.chance(0.5).then(|| self.small_int()),
            },
            14 => match self.below(3) {
                0 => Action::AcceptTrade {
                    offer_id: self.offer(),
                },
                1 => Action::DeclineTrade {
                    offer_id: self.offer(),
                },
                _ => Action::WithdrawTrade {
                    offer_id: self.offer(),
                },
            },
            15 | 16 => Action::ProposeTreaty {
                to: self.faction(),
                treaty_type: TreatyType::ALL[self.below(TreatyType::ALL.len())],
                terms: BTreeMap::new(),
                duration: self.chance(0.6).then(|| self.small_int()),
            },
            17 | 18 => match self.below(4) {
                0 | 1 => Action::AcceptTreaty {
                    treaty_id: self.treaty(),
                },
                2 => Action::DeclineTreaty {
                    treaty_id: self.treaty(),
                },
                _ => Action::BreakTreaty {
                    treaty_id: self.treaty(),
                },
            },
            19 => Action::Tribute {
                to: self.faction(),
                resources: self.bundle(),
            },
            20 => Action::DemandTribute {
                from: self.faction(),
                resources: self.bundle(),
                or_else: self.chance(0.3).then(|| "or else".to_owned()),
            },
            21 => Action::DeclareWar {
                target: self.faction(),
            },
            22 | 23 => Action::Attack {
                fleet: self.fleet_of(actor),
                target: if self.chance(0.5) {
                    AttackTarget::System {
                        system: self.system(),
                    }
                } else {
                    AttackTarget::Fleet {
                        fleet: self.fleet(),
                    }
                },
            },
            24 => {
                if self.chance(0.5) {
                    Action::Blockade {
                        fleet: self.fleet_of(actor),
                        target: if self.chance(0.5) {
                            BlockadeTarget::Route {
                                route: self.route(),
                            }
                        } else {
                            BlockadeTarget::System {
                                system: self.system(),
                            }
                        },
                    }
                } else {
                    Action::Raid {
                        fleet: self.fleet_of(actor),
                        route_id: self.route(),
                    }
                }
            }
            _ => Action::Espionage {
                target: self.faction(),
                operation_type: EspionageOperation::ALL[self.below(4)],
            },
        }
    }
}

/// The raw batch of one tick: a few actions per faction, plus the occasional
/// action from a faction that does not exist.
fn raw_batch(world: &World, state: &GameState, salt: i64) -> Vec<SubmittedAction> {
    let mut generator = Gen {
        rng: rng(
            world.seed ^ salt,
            state.tick,
            SaltDomain::Event,
            0x00F0_22ED,
        ),
        state,
        lanes: &world.lanes,
        profile: &world.profile,
    };
    let mut batch = Vec::new();
    let mut actors: Vec<FactionId> = state.factions.keys().cloned().collect();
    if generator.chance(0.1) {
        actors.push(FactionId::new("ghost-faction"));
    }
    for actor in actors {
        for order in 0..generator.below(5) {
            let action = generator.action(&actor);
            batch.push(SubmittedAction::new(
                actor.clone(),
                action,
                u32::try_from(order).unwrap(),
            ));
        }
    }
    batch
}

fn validated(world: &World, state: &GameState, raw: Vec<SubmittedAction>) -> Vec<SubmittedAction> {
    raw.into_iter()
        .filter(|sa| {
            validate(state, &sa.actor, &sa.action, &world.profile, &world.lanes).is_valid()
        })
        .collect()
}

// ===== the properties =====

fn physical_sum(b: ResourceBundle) -> f64 {
    b.energy + b.minerals + b.food + b.tech
}

/// Size limits that hold for any reachable state of `initial`'s world: every
/// collection the resolver can add to is capped per faction or per system by
/// the profile, and there is at most one live treaty per pair and type (plus
/// the ones that ended this tick or last).
struct Bounds {
    builds: usize,
    offers: usize,
    fleets: usize,
    routes: usize,
    orders: usize,
    treaties: usize,
    wars: usize,
    systems: usize,
}

impl Bounds {
    fn of(initial: &GameState, profile: &BalanceProfile) -> Self {
        let n = initial.factions.len();
        let pairs = n * n.saturating_sub(1) / 2;
        let cap = |v: i32| usize::try_from(v).unwrap_or(0);
        let systems = initial.systems.len();
        // Every planet slot could hold a market hub.
        let slots: usize = initial
            .systems
            .values()
            .flat_map(|s| s.planets.iter())
            .map(|p| usize::try_from(p.slots_total).unwrap_or(0))
            .sum();
        Self {
            builds: systems * cap(profile.shipyard.max_queue_per_system) * n.max(1),
            offers: n * cap(profile.trade.max_open_offers_per_faction),
            // A faction over the cap keeps the fleets it started with; a
            // hull founds a new fleet only below the cap.
            fleets: initial.fleets.len() + n * cap(profile.shipyard.max_fleets_per_faction),
            routes: initial.routes.len()
                + n * cap(profile.routes.base_routes_per_faction)
                + slots * cap(profile.routes.routes_per_market_hub),
            // Live orders are capped per faction; closed ones linger one tick.
            orders: initial.market_orders.len()
                + 2 * n * cap(profile.trade.max_open_orders_per_faction),
            treaties: initial.treaties.len() + pairs * TreatyType::ALL.len() * 3,
            wars: pairs,
            systems: initial.systems.len(),
        }
    }

    fn check(&self, state: &GameState, ctx: &str) {
        assert!(state.fleets.len() <= self.fleets, "{ctx}: fleets grew");
        assert!(state.routes.len() <= self.routes, "{ctx}: routes grew");
        assert!(
            state.ship_builds.len() <= self.builds,
            "{ctx}: ship builds grew"
        );
        assert!(
            state.trade_offers.len() <= self.offers,
            "{ctx}: offers grew"
        );
        assert!(state.victory_holds.len() <= 2, "{ctx}: victory holds grew");
        assert!(
            state.market_orders.len() <= self.orders,
            "{ctx}: orders grew"
        );
        assert!(
            state.treaties.len() <= self.treaties,
            "{ctx}: {} treaties",
            state.treaties.len()
        );
        assert!(state.wars.len() <= self.wars, "{ctx}: wars grew");
        assert_eq!(state.systems.len(), self.systems, "{ctx}: systems changed");
        for faction in state.factions.values() {
            assert!(faction.explored_systems.len() <= self.systems, "{ctx}: map");
            assert!(faction.revealed_intel.len() < state.factions.len().max(1) + 1);
            assert!(
                faction.tech_progress.len() <= 64,
                "{ctx}: tech progress grew"
            );
        }
    }
}

/// Milestones seen so far in one run.
#[derive(Default)]
struct Milestones {
    eliminations: usize,
    colonised: BTreeSet<SystemId>,
    unlocked: BTreeSet<String>,
    victory_ticks: BTreeSet<i64>,
}

impl Milestones {
    fn record(&mut self, before: &GameState, after: &GameState, events: &[PublicEvent], ctx: &str) {
        let mut alliances_this_tick = BTreeSet::new();
        for event in events {
            match event {
                PublicEvent::FactionEliminated { faction, .. } => {
                    // Announced only on the transition: not eliminated when
                    // the tick began (it held a system, or was a protected
                    // vassal), eliminated when it ended.
                    assert!(
                        !victory::is_eliminated(before, faction),
                        "{ctx}: {faction} announced eliminated again"
                    );
                    assert!(
                        victory::is_eliminated(after, faction),
                        "{ctx}: {faction} announced eliminated but is not"
                    );
                    self.eliminations += 1;
                }
                PublicEvent::ColonyFounded {
                    coloniser, system, ..
                } => {
                    assert_eq!(
                        before.systems[system].owner, None,
                        "{ctx}: colonised an owned system"
                    );
                    assert_eq!(
                        after.systems[system].owner.as_ref(),
                        Some(coloniser),
                        "{ctx}: colony not owned by its founder"
                    );
                    self.colonised.insert(system.clone());
                }
                PublicEvent::AllianceFormed { signatories, .. } => {
                    let mut key = signatories.clone();
                    key.sort();
                    assert!(
                        alliances_this_tick.insert(key),
                        "{ctx}: the same alliance formed twice in one tick"
                    );
                }
                PublicEvent::TechUnlocked { .. } => {
                    assert!(
                        self.unlocked.insert(
                            canonical(event).replace(&format!("tick=Long({})", before.tick), "")
                        ),
                        "{ctx}: a tech unlocked twice: {event:?}"
                    );
                }
                PublicEvent::VictoryAchieved { .. } => {
                    assert_eq!(
                        before.status,
                        GameStatus::Running,
                        "{ctx}: victory after the end"
                    );
                    self.victory_ticks.insert(before.tick);
                }
                _ => {}
            }
        }
        assert!(
            self.victory_ticks.len() <= 1,
            "{ctx}: victory announced on several ticks: {:?}",
            self.victory_ticks
        );
    }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * (1.0 + a.abs().max(b.abs()))
}

/// Resolves one tick with every property checked; returns the next state (tick
/// advanced) and the hash of the resolved state.
fn checked_tick(
    world: &World,
    state: GameState,
    batch: &[SubmittedAction],
    bounds: &Bounds,
    milestones: &mut Milestones,
    validated_input: bool,
) -> (GameState, String) {
    let tick = state.tick;
    let ctx = format!("{} tick {tick}", world.name);
    let before = state.clone();
    let audit = Resolver::resolve_audited(state, batch, &world.profile, world.seed, &world.lanes);
    let after = &audit.result.state;

    if let Err(e) = after.validate_strict() {
        panic!("{ctx}: {e:?}");
    }
    assert_eq!(
        after.tick, tick,
        "{ctx}: the resolver does not advance the tick"
    );
    assert_eq!(
        after.factions.keys().collect::<Vec<_>>(),
        before.factions.keys().collect::<Vec<_>>(),
        "{ctx}: factions changed"
    );
    if validated_input {
        bounds.check(after, &ctx);
    }

    // Conservation. Per faction (the four physical resources; Influence also
    // changes outside the ledger): after = max(0, before + credited - escrowed).
    let flows = audit.ledger.flows();
    let mut shortfall = 0.0;
    for (id, was) in &before.factions {
        let settled = audit.ledger.settle(id, was.stockpiles);
        let now = after.factions[id].stockpiles;
        for (got, want) in [
            (now.energy, settled.energy),
            (now.minerals, settled.minerals),
            (now.food, settled.food),
            (now.tech, settled.tech),
        ] {
            assert!(
                close(got, want),
                "{ctx}: {id} settled {got}, ledger says {want}"
            );
        }
        shortfall += physical_sum(audit.ledger.shortfall(id, was.stockpiles));
    }
    for part in [flows.credited, flows.escrowed, flows.transferred] {
        assert!(physical_sum(part).is_finite(), "{ctx}: non-finite flow");
    }
    // Movements between factions are zero-sum: they are part of both totals.
    let minted = flows.minted();
    let burned = flows.burned();
    for v in [
        minted.energy,
        minted.minerals,
        minted.food,
        minted.tech,
        burned.energy,
        burned.minerals,
        burned.food,
        burned.tech,
    ] {
        assert!(v >= -1e-6, "{ctx}: transfers exceed the totals ({v})");
    }
    let sum = |s: &GameState| -> f64 {
        s.factions
            .values()
            .map(|f| physical_sum(f.stockpiles))
            .sum()
    };
    let expected = sum(&before) + physical_sum(minted) - physical_sum(burned) + shortfall;
    assert!(
        close(sum(after), expected),
        "{ctx}: total {} but before + minted - burned + shortfall = {expected}",
        sum(after)
    );

    milestones.record(&before, after, &audit.result.events, &ctx);
    let hash = sha256_hex(after);
    (audit.result.state.with_tick(tick + 1), hash)
}

// ===== the tests =====

#[test]
fn validated_random_batches_keep_every_invariant_and_replay_identically() {
    for world in worlds() {
        let bounds = Bounds::of(&world.state, &world.profile);
        let mut milestones = Milestones::default();
        let mut state = world.state.clone();
        let mut log: Vec<Vec<SubmittedAction>> = Vec::with_capacity(TICKS);
        let mut hashes = Vec::with_capacity(TICKS);
        let (mut submitted, mut accepted) = (0_usize, 0_usize);
        for _ in 0..TICKS {
            let raw = raw_batch(&world, &state, 0);
            submitted += raw.len();
            let batch = validated(&world, &state, raw);
            accepted += batch.len();
            let (next, hash) = checked_tick(&world, state, &batch, &bounds, &mut milestones, true);
            log.push(batch);
            hashes.push(hash);
            state = next;
        }
        println!(
            "{}: {accepted} of {submitted} actions accepted over {TICKS} ticks; {} eliminations, \
             {} colonies, {} techs, victory at {:?}, final status {:?}",
            world.name,
            milestones.eliminations,
            milestones.colonised.len(),
            milestones.unlocked.len(),
            milestones.victory_ticks,
            state.status
        );
        // The generator must actually exercise the pipeline, both ways.
        assert!(
            accepted * 20 > submitted && accepted < submitted,
            "{}: {accepted} of {submitted} actions accepted",
            world.name
        );

        // Replay the recorded validated batches: identical hashes, tick for tick.
        let mut replayed = world.state.clone();
        for (i, batch) in log.iter().enumerate() {
            let tick = replayed.tick;
            let result =
                Resolver::resolve_result(replayed, batch, &world.profile, world.seed, &world.lanes);
            assert_eq!(
                sha256_hex(&result.state),
                hashes[i],
                "{}: replay diverged at tick index {i}",
                world.name
            );
            replayed = result.state.with_tick(tick + 1);
        }
        assert_eq!(sha256_hex(&replayed), sha256_hex(&state));
    }
}

/// The resolver is handed the raw batches, nothing filtered: it must still not
/// panic, and must still keep stockpiles real and resources conserved.
#[test]
fn unvalidated_random_batches_never_panic_or_corrupt_the_state() {
    for world in worlds() {
        let bounds = Bounds::of(&world.state, &world.profile);
        let mut milestones = Milestones::default();
        let mut state = world.state.clone();
        for _ in 0..RAW_TICKS {
            let raw = raw_batch(&world, &state, 0x5EED);
            state = checked_tick(&world, state, &raw, &bounds, &mut milestones, false).0;
        }
    }
}

/// The order a batch arrives in never matters.
#[test]
fn a_shuffled_batch_resolves_identically() {
    for world in worlds() {
        let mut state = world.state.clone();
        for _ in 0..40 {
            let tick = state.tick;
            let batch = validated(&world, &state, raw_batch(&world, &state, 7));
            let mut reversed = batch.clone();
            reversed.reverse();
            let a = Resolver::resolve_result(
                state.clone(),
                &batch,
                &world.profile,
                world.seed,
                &world.lanes,
            );
            let b = Resolver::resolve_result(
                state,
                &reversed,
                &world.profile,
                world.seed,
                &world.lanes,
            );
            assert_eq!(
                sha256_hex(&a.state),
                sha256_hex(&b.state),
                "{} tick {tick}",
                world.name
            );
            assert_eq!(a.events, b.events);
            state = a.state.with_tick(tick + 1);
        }
    }
}
