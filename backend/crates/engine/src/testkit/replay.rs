//! The golden replay scenario: a 14-tick, four-faction match on the shipped
//! `small-default` profile whose action log touches every resolution step
//! (diplomacy, espionage, movement and interception, combat and capture,
//! interdiction, development, the market, production, influence, elimination
//! and victory), plus the loop that replays a match tick by tick.

use std::collections::BTreeMap;

use crate::action::{Action, AttackTarget, BlockadeTarget, EspionageOperation};
use crate::config::BalanceProfile;
use crate::hash::sha256_hex;
use crate::map::LaneNetwork;
use crate::resolve::{PublicEvent, Resolver, SubmittedAction};
use crate::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, MarketOrder, MarketOrderId, MarketSide,
    OrderStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Route, RouteId, RouteKind,
    RouteStatus, Ship, SystemId, TechId, TechProgress, TechStatus, Treaty, TreatyId, TreatyStatus,
    TreatyType,
};

/// The scenario's match seed.
pub const SEED: i64 = 0x000C_0FFE_E123;
/// The tick the scenario starts at.
pub const START_TICK: i64 = 0;
/// How many ticks the scenario replays.
pub const TICKS: usize = 14;

/// The tick alpha's strike fleet, moved up to the captured front, assaults
/// beta's capital on.
const ASSAULT_TICK: i64 = 6;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident: $ty:ident = $value:literal;)*) => {
        $(
            $(#[$doc])*
            #[must_use]
            pub fn $name() -> $ty {
                $ty::new($value)
            }
        )*
    };
}

ids! {
    /// The aggressor.
    alpha: FactionId = "alpha";
    /// The victim.
    beta: FactionId = "beta";
    /// Alpha's ally and raider.
    gamma: FactionId = "gamma";
    /// The bystander trader.
    delta: FactionId = "delta";
    /// Alpha's capital.
    alpha_home: SystemId = "sys-alpha-home";
    /// Alpha's forward base.
    alpha_fwd: SystemId = "sys-alpha-fwd";
    /// Beta's lightly held front.
    beta_front: SystemId = "sys-beta-front";
    /// Beta's capital.
    beta_home: SystemId = "sys-beta-home";
    /// Gamma's capital.
    gamma_home: SystemId = "sys-gamma-home";
    /// Gamma's market hub.
    gamma_hub: SystemId = "sys-gamma-hub";
    /// Delta's capital.
    delta_home: SystemId = "sys-delta-home";
    /// The neutral frontier system.
    frontier: SystemId = "sys-frontier";
    /// Alpha's strike fleet.
    alpha_strike: FleetId = "fleet-alpha-strike";
    /// Beta's garrison.
    beta_garrison: FleetId = "fleet-beta-garrison";
    /// Gamma's raider, parked at the beta front.
    gamma_raider: FleetId = "fleet-gamma-raider";
    /// Delta's expedition, which runs the contested lane.
    delta_exped: FleetId = "fleet-delta-exped";
    /// Delta's scout.
    delta_runner: FleetId = "fleet-delta-runner";
    /// Beta's commercial route.
    beta_route: RouteId = "route-beta-commerce";
    /// Gamma's commercial route.
    gamma_route: RouteId = "route-gamma-commerce";
    /// The proposed alpha-gamma alliance.
    ag_alliance: TreatyId = "treaty-alpha-gamma-alliance";
    /// The active alpha-beta non-aggression pact.
    ab_nap: TreatyId = "treaty-alpha-beta-nap";
    /// Gamma's resting sell order.
    sell_minerals: MarketOrderId = "order-gamma-sell";
    /// Delta's crossing buy order.
    buy_minerals: MarketOrderId = "order-delta-buy";
    /// Planet of [`alpha_home`].
    alpha_p: PlanetId = "planet-alpha-home";
    /// Planet of [`alpha_fwd`].
    alpha_fwd_p: PlanetId = "planet-alpha-fwd";
    /// Planet of [`beta_front`].
    beta_front_p: PlanetId = "planet-beta-front";
    /// Planet of [`beta_home`].
    beta_home_p: PlanetId = "planet-beta-home";
    /// Planet of [`gamma_home`].
    gamma_p: PlanetId = "planet-gamma-home";
    /// Planet of [`gamma_hub`].
    gamma_hub_p: PlanetId = "planet-gamma-hub";
    /// Planet of [`delta_home`].
    delta_p: PlanetId = "planet-delta-home";
    /// The tech gamma starts with.
    improved_extraction: TechId = "improvedExtraction";
    /// The tech alpha researches.
    diplomatic_corps: TechId = "diplomaticCorps";
}

/// The shipped `small-default` balance profile, with the Domination hold
/// timer off: the scripted match is only [`TICKS`] ticks long, shorter than
/// the shipped hold, and must still run to its conclusion.
#[must_use]
pub fn profile() -> BalanceProfile {
    let mut profile = BalanceProfile::small_default();
    profile.victory.domination.hold_ticks = 0;
    profile
}

/// The scenario's lane graph.
///
/// # Panics
/// Never: the lanes are literals.
#[must_use]
pub fn lanes() -> LaneNetwork {
    let lanes = [
        (alpha_home(), alpha_fwd(), 1),
        (alpha_fwd(), beta_front(), 2),
        (beta_front(), beta_home(), 2),
        (gamma_home(), gamma_hub(), 1),
        (gamma_hub(), beta_front(), 2),
        (delta_home(), frontier(), 1),
        (frontier(), beta_front(), 2),
    ];
    let mut builder = LaneNetwork::builder();
    for (a, b, length) in lanes {
        builder = builder.add_lane(a, b, length).expect("literal lane");
    }
    builder.build()
}

const fn stock(e: f64, m: f64, f: f64, t: f64, inf: f64) -> ResourceBundle {
    ResourceBundle::new(e, m, f, t, inf)
}

const fn active(slot: i32, building_type: BuildingType) -> Building {
    Building::new(slot, building_type, BuildingStatus::Active, 0)
}

fn faction(
    id: FactionId,
    stockpiles: ResourceBundle,
    tech: BTreeMap<TechId, TechProgress>,
) -> Faction {
    let name = format!("Sovereign-{id}");
    Faction::new(id, name, 0.0, stockpiles, tech)
}

fn colony(
    id: SystemId,
    owner: FactionId,
    planet: PlanetId,
    biome: Biome,
    planet_pop: i64,
    buildings: Vec<Building>,
    system_pop: i64,
) -> ActiveSystem {
    let width = i64::try_from(id.as_str().chars().count()).unwrap_or(i64::MAX);
    ActiveSystem {
        name: format!("sys-{id}"),
        coords: Coords::new(width, 1),
        id,
        owner: Some(owner),
        planets: vec![Planet::new(planet, biome, 6, planet_pop, buildings)],
        population: system_pop,
        loyalty: 1.0,
    }
}

fn route(id: RouteId, owner: FactionId, a: SystemId, b: SystemId, volume: f64) -> Route {
    Route {
        id,
        owner,
        system_a: a,
        system_b: b,
        kind: RouteKind::Commercial,
        resources: vec![PhysicalResource::Minerals],
        volume,
        status: RouteStatus::Active,
    }
}

fn order(
    id: MarketOrderId,
    faction: FactionId,
    side: MarketSide,
    price: f64,
    placed_tick: i64,
) -> MarketOrder {
    MarketOrder {
        id,
        hub_system: gamma_hub(),
        faction,
        side,
        resource: PhysicalResource::Minerals,
        quantity: 40.0,
        price,
        placed_tick,
        expires_tick: 1_000,
        addressee: None,
        status: OrderStatus::Open,
    }
}

/// The scenario's starting snapshot.
#[must_use]
pub fn initial_state() -> GameState {
    use BuildingType::{
        Farm, MarketHub, Mine, Monument, ResearchLab, Shipyard, SolarArray, Terraformer,
    };

    let gamma_tech = BTreeMap::from([(
        improved_extraction(),
        TechProgress::new(improved_extraction(), TechStatus::Unlocked, 0),
    )]);
    let none = BTreeMap::new;

    GameState::new(SEED, START_TICK, GameStatus::Running, "small-default", 1)
        .with_faction(faction(
            alpha(),
            stock(5000.0, 5000.0, 5000.0, 5000.0, 200.0),
            none(),
        ))
        .with_faction(faction(
            beta(),
            stock(5000.0, 5000.0, 5000.0, 5000.0, 50.0),
            none(),
        ))
        .with_faction(faction(
            gamma(),
            stock(5000.0, 5000.0, 5000.0, 5000.0, 100.0),
            gamma_tech,
        ))
        .with_faction(faction(
            delta(),
            stock(5000.0, 5000.0, 5000.0, 5000.0, 50.0),
            none(),
        ))
        // alpha: a monument capital plus a forward base.
        .with_system(colony(
            alpha_home(),
            alpha(),
            alpha_p(),
            Biome::Arid,
            4,
            vec![
                active(0, Mine),
                active(1, Farm),
                active(2, Monument),
                active(3, Shipyard),
            ],
            4,
        ))
        .with_system(colony(
            alpha_fwd(),
            alpha(),
            alpha_fwd_p(),
            Biome::Terran,
            2,
            vec![active(0, SolarArray), active(1, Farm)],
            2,
        ))
        // beta: an ungarrisoned front, then the capital.
        .with_system(colony(
            beta_front(),
            beta(),
            beta_front_p(),
            Biome::Terran,
            3,
            vec![active(0, Mine), active(1, Farm)],
            3,
        ))
        .with_system(colony(
            beta_home(),
            beta(),
            beta_home_p(),
            Biome::Arid,
            5,
            vec![active(0, Mine), active(1, Farm), active(2, ResearchLab)],
            5,
        ))
        // gamma: home plus a market hub.
        .with_system(colony(
            gamma_home(),
            gamma(),
            gamma_p(),
            Biome::Arid,
            3,
            vec![active(0, Mine), active(1, Farm)],
            3,
        ))
        .with_system(colony(
            gamma_hub(),
            gamma(),
            gamma_hub_p(),
            Biome::Terran,
            2,
            vec![active(0, MarketHub), active(1, Farm)],
            2,
        ))
        // delta: a toxic home world with a terraformer.
        .with_system(colony(
            delta_home(),
            delta(),
            delta_p(),
            Biome::Toxic,
            1,
            vec![active(0, Terraformer), active(1, Farm)],
            1,
        ))
        .with_system(ActiveSystem {
            id: frontier(),
            name: "sys-frontier".to_owned(),
            coords: Coords::new(9, 9),
            owner: None,
            planets: Vec::new(),
            population: 0,
            loyalty: 1.0,
        })
        .with_fleet(Fleet::stationed(
            alpha_strike(),
            alpha(),
            alpha_fwd(),
            FleetStance::Aggressive,
            vec![Ship::new("cruiser", 6), Ship::new("corvette", 4)],
        ))
        .with_fleet(Fleet::stationed(
            beta_garrison(),
            beta(),
            beta_home(),
            FleetStance::Defensive,
            vec![Ship::new("corvette", 2)],
        ))
        .with_fleet(Fleet::stationed(
            gamma_raider(),
            gamma(),
            beta_front(),
            FleetStance::Aggressive,
            vec![Ship::new("corvette", 3)],
        ))
        .with_fleet(Fleet::stationed(
            delta_exped(),
            delta(),
            frontier(),
            FleetStance::Evasive,
            vec![Ship::new("corvette", 2)],
        ))
        .with_fleet(Fleet::stationed(
            delta_runner(),
            delta(),
            delta_home(),
            FleetStance::Balanced,
            vec![Ship::new("scout", 1)],
        ))
        .with_route(route(beta_route(), beta(), beta_front(), beta_home(), 80.0))
        .with_route(route(
            gamma_route(),
            gamma(),
            gamma_home(),
            gamma_hub(),
            60.0,
        ))
        .with_treaty(Treaty {
            id: ag_alliance(),
            treaty_type: TreatyType::Alliance,
            parties: vec![alpha(), gamma()],
            terms: BTreeMap::new(),
            signed_tick: START_TICK,
            expires_tick: i64::MAX,
            status: TreatyStatus::Proposed,
        })
        .with_treaty(Treaty {
            id: ab_nap(),
            treaty_type: TreatyType::NonAggression,
            parties: vec![alpha(), beta()],
            terms: BTreeMap::new(),
            signed_tick: START_TICK,
            expires_tick: 200,
            status: TreatyStatus::Active,
        })
        // A resting sell at 2.0 crossed by a later buy at 3.0.
        .with_market_order(order(
            sell_minerals(),
            gamma(),
            MarketSide::Sell,
            2.0,
            START_TICK,
        ))
        .with_market_order(order(
            buy_minerals(),
            delta(),
            MarketSide::Buy,
            3.0,
            START_TICK + 1,
        ))
}

/// The recorded action log, keyed by absolute tick.
#[must_use]
pub fn action_log() -> BTreeMap<i64, Vec<SubmittedAction>> {
    let sa = SubmittedAction::new;
    let espionage = |target: FactionId, operation_type| Action::Espionage {
        target,
        operation_type,
    };
    BTreeMap::from([
        (
            1,
            vec![
                sa(
                    gamma(),
                    Action::AcceptTreaty {
                        treaty_id: ag_alliance(),
                    },
                    0,
                ),
                sa(
                    alpha(),
                    Action::Build {
                        planet: alpha_fwd_p(),
                        slot: 2,
                        building_type: BuildingType::Mine,
                    },
                    0,
                ),
                sa(
                    alpha(),
                    Action::Research {
                        tech_id: diplomatic_corps(),
                    },
                    1,
                ),
                sa(delta(), Action::Terraform { planet: delta_p() }, 0),
            ],
        ),
        (
            2,
            vec![
                sa(
                    alpha(),
                    Action::BreakTreaty {
                        treaty_id: ab_nap(),
                    },
                    0,
                ),
                sa(alpha(), Action::DeclareWar { target: beta() }, 1),
                sa(
                    delta(),
                    Action::MoveFleet {
                        fleet: delta_exped(),
                        path: vec![beta_front()],
                        destination: beta_front(),
                    },
                    0,
                ),
                // The JVM script raided and blockaded on tick 3; by then the
                // front has fallen and beta's route is suspended, so the
                // interdiction now lands a tick earlier.
                sa(
                    gamma(),
                    Action::Raid {
                        fleet: gamma_raider(),
                        route_id: beta_route(),
                    },
                    0,
                ),
                sa(
                    gamma(),
                    Action::Blockade {
                        fleet: gamma_raider(),
                        target: BlockadeTarget::Route {
                            route: beta_route(),
                        },
                    },
                    1,
                ),
            ],
        ),
        (
            3,
            vec![
                sa(
                    alpha(),
                    Action::Attack {
                        fleet: alpha_strike(),
                        target: AttackTarget::System {
                            system: beta_front(),
                        },
                    },
                    0,
                ),
                sa(
                    alpha(),
                    Action::Tribute {
                        to: gamma(),
                        resources: stock(0.0, 100.0, 0.0, 0.0, 0.0),
                    },
                    1,
                ),
                sa(gamma(), espionage(beta(), EspionageOperation::Scout), 2),
                // The JVM script had delta open a route to the unowned
                // frontier; a route now needs both ends in friendly hands.
                sa(
                    alpha(),
                    Action::EstablishRoute {
                        system_a: alpha_home(),
                        system_b: alpha_fwd(),
                        kind: RouteKind::Commercial,
                        resources: vec![PhysicalResource::Minerals],
                        volume: 10.0,
                    },
                    2,
                ),
            ],
        ),
        (
            4,
            vec![
                // Not in the JVM script: under the range rule the strike fleet
                // must advance to the captured front before it can assault the
                // capital two lanes away.
                sa(
                    alpha(),
                    Action::MoveFleet {
                        fleet: alpha_strike(),
                        path: vec![beta_front()],
                        destination: beta_front(),
                    },
                    0,
                ),
                sa(
                    delta(),
                    espionage(beta(), EspionageOperation::StealIntel),
                    0,
                ),
                sa(gamma(), espionage(beta(), EspionageOperation::Sabotage), 0),
            ],
        ),
        (
            5,
            vec![sa(
                gamma(),
                espionage(beta(), EspionageOperation::InciteUnrest),
                0,
            )],
        ),
        (
            // The JVM script assaulted on tick 5, from two lanes away.
            ASSAULT_TICK,
            vec![sa(
                alpha(),
                Action::Attack {
                    fleet: alpha_strike(),
                    target: AttackTarget::System {
                        system: beta_home(),
                    },
                },
                0,
            )],
        ),
    ])
}

/// What replaying a match produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// The canonical hash of each resolved tick's state (before the tick bump).
    pub per_tick_hashes: Vec<String>,
    /// Each tick's public events, in emission order.
    pub per_tick_events: Vec<Vec<PublicEvent>>,
    /// The snapshot after the last tick (tick already advanced).
    pub final_state: GameState,
}

impl Run {
    /// How many ticks were replayed.
    #[must_use]
    pub const fn tick_count(&self) -> usize {
        self.per_tick_hashes.len()
    }

    /// The flat, tick-ordered event log.
    #[must_use]
    pub fn event_log(&self) -> Vec<PublicEvent> {
        self.per_tick_events.iter().flatten().cloned().collect()
    }
}

/// Replays `ticks` ticks from `initial`: resolve the tick's logged batch, hash
/// the result, advance the tick.
#[must_use]
pub fn run(
    initial: GameState,
    action_log_by_tick: &BTreeMap<i64, Vec<SubmittedAction>>,
    profile: &BalanceProfile,
    seed: i64,
    lanes: &LaneNetwork,
    ticks: usize,
) -> Run {
    let mut hashes = Vec::with_capacity(ticks);
    let mut events = Vec::with_capacity(ticks);
    let mut state = initial;
    for _ in 0..ticks {
        let tick = state.tick;
        let batch = action_log_by_tick.get(&tick).map_or(&[][..], Vec::as_slice);
        let result = Resolver::resolve_result(state, batch, profile, seed, lanes);
        hashes.push(sha256_hex(&result.state));
        events.push(result.events);
        state = result.state.with_tick(tick + 1);
    }
    Run {
        per_tick_hashes: hashes,
        per_tick_events: events,
        final_state: state,
    }
}

/// Replays the golden scenario from scratch with `seed`.
#[must_use]
pub fn golden_run(seed: i64) -> Run {
    run(
        initial_state(),
        &action_log(),
        &profile(),
        seed,
        &lanes(),
        TICKS,
    )
}
