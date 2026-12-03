//! The validator's world: factions `alpha` and `beta`, each owning one system
//! with one three-slot planet and one fleet; a neutral third system; a route and
//! a directed trade offer owned by `beta`. Every gameplay number is
//! hand-authored — nothing here is read from the shipped balance profiles.

use std::collections::BTreeMap;

use super::table;
use crate::config::{
    BalanceProfile, Colonisation, Combat, Construction, Diplomacy, Diplomatic, Domination,
    Economic, Espionage, HomePlacement, Influence, Kardashev, Market, Movement, Population,
    Production, Progression, Reputation, Resources, Routes, ScoreWeights, Season, Shipyard,
    Survival, Tech, Tick, Trade, Victory, Wonder,
};
use crate::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, MarketOrder, MarketOrderId, MarketSide,
    OrderStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Route, RouteId, RouteKind,
    RouteStatus, Ship, SystemId, TechId, TechProgress, Treaty, TreatyId, TreatyStatus, TreatyType,
};

/// The acting faction in most tests.
#[must_use]
pub fn alpha() -> FactionId {
    FactionId::new("alpha")
}

/// The other faction.
#[must_use]
pub fn beta() -> FactionId {
    FactionId::new("beta")
}

/// The system `alpha` owns.
#[must_use]
pub fn sys_a() -> SystemId {
    SystemId::new("sysA")
}

/// The system `beta` owns.
#[must_use]
pub fn sys_b() -> SystemId {
    SystemId::new("sysB")
}

/// The unowned system.
#[must_use]
pub fn sys_neutral() -> SystemId {
    SystemId::new("sysN")
}

/// The planet in [`sys_a`].
#[must_use]
pub fn planet_a() -> PlanetId {
    PlanetId::new("planetA")
}

/// The planet in [`sys_b`].
#[must_use]
pub fn planet_b() -> PlanetId {
    PlanetId::new("planetB")
}

/// `alpha`'s fleet, parked at [`sys_a`].
#[must_use]
pub fn fleet_a() -> FleetId {
    FleetId::new("fleetA")
}

/// `beta`'s fleet, parked at [`sys_b`].
#[must_use]
pub fn fleet_b() -> FleetId {
    FleetId::new("fleetB")
}

/// `beta`'s route between [`sys_b`] and [`sys_neutral`].
#[must_use]
pub fn route_b() -> RouteId {
    RouteId::new("routeB")
}

/// The id every fixture treaty uses.
#[must_use]
pub fn treaty_1() -> TreatyId {
    TreatyId::new("treaty1")
}

/// `beta`'s trade offer addressed to `alpha`.
#[must_use]
pub fn offer_1() -> MarketOrderId {
    MarketOrderId::new("offer1")
}

/// The one tech node of the fixture profile.
#[must_use]
pub fn tech_drive() -> TechId {
    TechId::new("warpDrive")
}

/// 1000 of every resource: enough for anything.
#[must_use]
pub const fn rich() -> ResourceBundle {
    ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 1000.0)
}

/// A terran planet with 100 population.
#[must_use]
pub fn planet_with_slots(id: PlanetId, slots: i32, buildings: Vec<Building>) -> Planet {
    Planet::new(id, Biome::Terran, slots, 100, buildings)
}

/// A finished building in `slot`.
#[must_use]
pub const fn active_building(slot: i32, building_type: BuildingType) -> Building {
    Building::new(slot, building_type, BuildingStatus::Active, 0)
}

/// A system owned by `owner` (100 population, full loyalty, at the origin).
#[must_use]
pub fn owned_system(id: SystemId, owner: FactionId, planets: Vec<Planet>) -> ActiveSystem {
    ActiveSystem {
        name: format!("name-{id}"),
        id,
        coords: Coords::new(0, 0),
        owner: Some(owner),
        planets,
        population: 100,
        loyalty: 1.0,
    }
}

/// An unowned, unpopulated system.
#[must_use]
pub fn neutral_system(id: SystemId, planets: Vec<Planet>) -> ActiveSystem {
    ActiveSystem {
        name: format!("name-{id}"),
        id,
        coords: Coords::new(1, 1),
        owner: None,
        planets,
        population: 0,
        loyalty: 1.0,
    }
}

/// A one-scout defensive fleet parked at `at`.
#[must_use]
pub fn fleet_at(id: FleetId, owner: FactionId, at: SystemId) -> Fleet {
    Fleet::stationed(
        id,
        owner,
        at,
        FleetStance::Defensive,
        vec![Ship::new("scout", 1)],
    )
}

/// A neutral-reputation faction.
#[must_use]
pub fn faction(
    id: FactionId,
    stockpiles: ResourceBundle,
    tech: BTreeMap<TechId, TechProgress>,
) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stockpiles, tech)
}

fn treaty(treaty_type: TreatyType, p1: FactionId, p2: FactionId, status: TreatyStatus) -> Treaty {
    Treaty {
        id: treaty_1(),
        treaty_type,
        parties: vec![p1, p2],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: 100,
        status,
    }
}

/// An active [`treaty_1`] between two factions.
#[must_use]
pub fn active_treaty(treaty_type: TreatyType, p1: FactionId, p2: FactionId) -> Treaty {
    treaty(treaty_type, p1, p2, TreatyStatus::Active)
}

/// A proposed (not yet accepted) [`treaty_1`] between two factions.
#[must_use]
pub fn proposed_treaty(treaty_type: TreatyType, p1: FactionId, p2: FactionId) -> Treaty {
    treaty(treaty_type, p1, p2, TreatyStatus::Proposed)
}

/// An active commercial minerals route.
#[must_use]
pub fn route_owned_by(id: RouteId, owner: FactionId, a: SystemId, b: SystemId) -> Route {
    Route {
        id,
        owner,
        system_a: a,
        system_b: b,
        kind: RouteKind::Commercial,
        resources: vec![PhysicalResource::Minerals],
        volume: 10.0,
        status: RouteStatus::Active,
    }
}

/// An open sell offer addressed to `alpha` that expires at tick 1000.
#[must_use]
pub fn offer(id: MarketOrderId, owner: FactionId) -> MarketOrder {
    offer_to(id, owner, alpha(), 1000)
}

/// An open sell offer of 10 minerals at price 1, hubbed at [`sys_a`].
#[must_use]
pub fn offer_to(
    id: MarketOrderId,
    owner: FactionId,
    addressee: FactionId,
    expires_tick: i64,
) -> MarketOrder {
    MarketOrder {
        id,
        hub_system: sys_a(),
        faction: owner,
        side: MarketSide::Sell,
        resource: PhysicalResource::Minerals,
        quantity: 10.0,
        price: 1.0,
        placed_tick: 0,
        expires_tick,
        addressee: Some(addressee),
        status: OrderStatus::Open,
    }
}

/// The default world at tick 5 (seed 42, running, no wars, no treaties).
#[must_use]
pub fn base_state() -> GameState {
    base_state_with(Vec::new(), rich(), BTreeMap::new(), Vec::new())
}

/// The default world with the given treaties, `alpha`'s stockpiles and tech, and
/// the buildings on [`planet_a`].
#[must_use]
pub fn base_state_with(
    treaties: Vec<Treaty>,
    alpha_stockpiles: ResourceBundle,
    alpha_tech: BTreeMap<TechId, TechProgress>,
    planet_a_buildings: Vec<Building>,
) -> GameState {
    let mut state = GameState::new(42, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha(), alpha_stockpiles, alpha_tech))
        .with_faction(faction(beta(), rich(), BTreeMap::new()))
        .with_system(owned_system(
            sys_a(),
            alpha(),
            vec![planet_with_slots(planet_a(), 3, planet_a_buildings)],
        ))
        .with_system(owned_system(
            sys_b(),
            beta(),
            vec![planet_with_slots(planet_b(), 3, Vec::new())],
        ))
        .with_system(neutral_system(sys_neutral(), Vec::new()))
        .with_fleet(fleet_at(fleet_a(), alpha(), sys_a()))
        .with_fleet(fleet_at(fleet_b(), beta(), sys_b()))
        .with_route(route_owned_by(route_b(), beta(), sys_b(), sys_neutral()))
        .with_market_order(offer(offer_1(), beta()));
    for treaty in treaties {
        state.put_treaty(treaty);
    }
    state
}

/// The default world with `x` and `y` at war since tick 1.
///
/// # Panics
/// If `x == y` (a faction cannot be at war with itself).
#[must_use]
pub fn base_state_at_war(x: FactionId, y: FactionId) -> GameState {
    match base_state().with_war(x, y, 1) {
        Ok(state) => state,
        Err(e) => panic!("{e}"),
    }
}

/// The default world whose whole order book is the single `order`.
#[must_use]
pub fn base_state_with_offer(order: MarketOrder) -> GameState {
    base_state().with_market_orders(BTreeMap::from([(order.id.clone(), order)]))
}

/// The default world in which `alpha` has already explored `system`.
#[must_use]
pub fn base_state_with_explored(system: SystemId) -> GameState {
    let mut state = base_state();
    if let Some(explorer) = state.factions.remove(&alpha()) {
        state.put_faction(explorer.with_explored(system));
    }
    state
}

/// The victory block every fixture profile shares.
#[must_use]
pub const fn victory() -> Victory {
    Victory::parameters_only(
        Domination {
            system_pct: 0.6,
            hold_ticks: 0,
            seat_discount: 0.0,
            min_system_pct: 0.0,
        },
        Economic {
            influence_target: 1000.0,
            or_top_for_ticks: 50,
            or_top_min_share: 0.5,
        },
        Diplomatic {
            alliance_majority_pct: 0.6,
            hold_ticks: 0,
        },
        Survival { tick_limit: 1000 },
        Wonder {
            stages: 3,
            hold_ticks: 50,
        },
        ScoreWeights {
            systems: 1.0,
            influence: 1.0,
            economy: 1.0,
            tech: 1.0,
            reputation: 1.0,
            military: 1.0,
            centrality: 1.0,
        },
    )
}

/// The tech block every fixture profile shares: the single node [`tech_drive`].
#[must_use]
pub fn tech() -> Tech {
    Tech::new(
        table([("warpDrive", 100.0)]),
        table([("warpDrive", 5)]),
        table([("warpDrive", 1.5)]),
        BTreeMap::new(),
        BTreeMap::new(),
    )
}

/// Assembles a profile from the groups fixtures vary; everything else is the
/// shared fixture value or the group's inert default.
#[must_use]
pub fn profile_from(
    population: Population,
    combat: Combat,
    movement: Movement,
    diplomacy: Diplomacy,
) -> BalanceProfile {
    BalanceProfile {
        name: "small-default".to_owned(),
        version: 1,
        resources: Resources::new(BTreeMap::new(), BTreeMap::new(), 0.1),
        population,
        market: Market::new("priceTimePriority", 0.5, "ENERGY"),
        construction: Construction::new(
            table([("mine", 3)]),
            table([("mine", ResourceBundle::new(0.0, 50.0, 0.0, 0.0, 0.0))]),
            table([("toxic", "arid".to_owned())]),
        ),
        combat,
        movement,
        tech: tech(),
        diplomacy,
        victory: victory(),
        tick: Tick::new(1000, 2, 5000),
        home_placement: HomePlacement::default(),
        espionage: Espionage::default(),
        influence: Influence::default(),
        progression: Progression::default(),
        season: Season::default(),
        production: Production::default(),
        kardashev: Kardashev::default(),
        shipyard: Shipyard::default(),
        trade: Trade::default(),
        routes: Routes::default(),
        colonisation: Colonisation::inert(),
        war: crate::config::War::default(),
        bootstrap: crate::config::MatchBootstrap::default(),
    }
}

/// The basic combat block of the fixture profile.
#[must_use]
pub fn combat() -> Combat {
    Combat::basic(table([("scout", 1.0)]), vec![0.8, 1.2], 0.2, 0.3, 0.1)
}

/// A minimal, hand-authored profile for validation tests.
///
/// It is deliberately *not* loader-valid (its tables are nearly empty): tests
/// that need a shippable profile load an embedded one instead.
#[must_use]
pub fn profile() -> BalanceProfile {
    profile_from(
        Population::new(1.0, 0.5, 0.1, 5, BTreeMap::new()),
        combat(),
        Movement::new(0.5, true),
        Diplomacy::new(Reputation::new(1.0, 1.0, 1.0, 1.0), BTreeMap::new()),
    )
}
