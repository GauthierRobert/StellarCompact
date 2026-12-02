//! Hand-built states for the sovereign and fog tests (the Java `SovereignFixtures`).

use std::collections::BTreeMap;

use stellar_engine::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, MarketOrder, MarketOrderId, MarketSide,
    OrderStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Ship, SystemId, TechId,
    TechProgress, TechStatus, Treaty, TreatyId, TreatyStatus, TreatyType,
};
use stellar_orchestrator::view::{SystemAdjacency, WorldView, WorldViewBuilder};

pub fn fid(s: &str) -> FactionId {
    FactionId::new(s)
}
pub fn sid(s: &str) -> SystemId {
    SystemId::new(s)
}
pub fn pid(s: &str) -> PlanetId {
    PlanetId::new(s)
}
pub fn flid(s: &str) -> FleetId {
    FleetId::new(s)
}

pub fn alpha() -> FactionId {
    fid("alpha")
}
pub fn beta() -> FactionId {
    fid("beta")
}
pub fn gamma() -> FactionId {
    fid("gamma")
}
pub fn enemy() -> FactionId {
    fid("enemy")
}
pub fn sys_a() -> SystemId {
    sid("sysA")
}
pub fn sys_b() -> SystemId {
    sid("sysB")
}
pub fn sys_neutral() -> SystemId {
    sid("sysN")
}
pub fn sys_neutral2() -> SystemId {
    sid("sysN2")
}
pub fn planet_a() -> PlanetId {
    pid("planetA")
}
pub fn planet_b() -> PlanetId {
    pid("planetB")
}
pub fn planet_n1() -> PlanetId {
    pid("planetN1")
}
pub fn planet_n2() -> PlanetId {
    pid("planetN2")
}
pub fn planet_m1() -> PlanetId {
    pid("planetM1")
}
pub fn fleet_a() -> FleetId {
    flid("fleetA")
}
pub fn fleet_b() -> FleetId {
    flid("fleetB")
}

// --- fog scenario ids: ALPHA observes, GAMMA is an ally, ENEMY is hostile.
pub fn sys_own() -> SystemId {
    sid("sysOwn")
}
pub fn sys_adj_enemy() -> SystemId {
    sid("sysAdjEnemy")
}
pub fn sys_ally() -> SystemId {
    sid("sysAlly")
}
pub fn sys_hidden_enemy() -> SystemId {
    sid("sysHiddenEnemy")
}
pub fn fleet_own() -> FleetId {
    flid("fleetOwn")
}
pub fn fleet_enemy_hidden() -> FleetId {
    flid("fleetEnemyHidden")
}
pub fn fleet_enemy_adj() -> FleetId {
    flid("fleetEnemyAdj")
}
pub fn treaty_alliance() -> TreatyId {
    TreatyId::new("treatyAlliance")
}
pub fn treaty_third_party() -> TreatyId {
    TreatyId::new("treatyThirdParty")
}
pub fn offer_to_alpha() -> MarketOrderId {
    MarketOrderId::new("offerToAlpha")
}

pub const fn rich() -> ResourceBundle {
    ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 1000.0)
}
pub const fn poor() -> ResourceBundle {
    ResourceBundle::new(0.0, 0.0, 0.0, 0.0, 0.0)
}
/// (energy, minerals, food, tech, influence)
pub const fn bundle(e: f64, m: f64, f: f64, t: f64, i: f64) -> ResourceBundle {
    ResourceBundle::new(e, m, f, t, i)
}

pub fn faction(id: FactionId, stockpiles: ResourceBundle) -> Faction {
    let name = format!("F-{id}");
    Faction::new(id, name, 0.0, stockpiles, BTreeMap::new())
}

pub fn empty_planet(id: PlanetId, slots: i32) -> Planet {
    Planet::new(id, Biome::Terran, slots, 100, Vec::new())
}

/// A single-slot planet whose only slot is occupied.
pub fn full_planet(id: PlanetId) -> Planet {
    one_building_planet(id, BuildingType::Mine)
}

pub fn shipyard_planet(id: PlanetId) -> Planet {
    one_building_planet(id, BuildingType::Shipyard)
}

fn one_building_planet(id: PlanetId, building: BuildingType) -> Planet {
    Planet::new(
        id,
        Biome::Terran,
        1,
        100,
        vec![Building::new(0, building, BuildingStatus::Active, 0)],
    )
}

pub fn system(
    id: SystemId,
    coords: (i64, i64),
    owner: Option<FactionId>,
    planets: Vec<Planet>,
    population: i64,
) -> ActiveSystem {
    ActiveSystem {
        name: format!("name-{id}"),
        id,
        coords: Coords::new(coords.0, coords.1),
        owner,
        planets,
        population,
        loyalty: 1.0,
    }
}

pub fn owned_system(id: SystemId, owner: FactionId, planets: Vec<Planet>) -> ActiveSystem {
    system(id, (0, 0), Some(owner), planets, 100)
}

pub fn neutral_system(id: SystemId, planets: Vec<Planet>) -> ActiveSystem {
    system(id, (1, 1), None, planets, 0)
}

pub fn shipyard_system(id: SystemId, owner: FactionId, shipyard: PlanetId) -> ActiveSystem {
    owned_system(id, owner, vec![shipyard_planet(shipyard)])
}

pub fn fleet_at(id: FleetId, owner: FactionId, at: SystemId) -> Fleet {
    fleet_of(id, owner, at, "scout", 1)
}

pub fn fleet_of(id: FleetId, owner: FactionId, at: SystemId, spec: &str, ships: i32) -> Fleet {
    Fleet::stationed(
        id,
        owner,
        at,
        FleetStance::Defensive,
        vec![Ship::new(spec, ships)],
    )
}

pub fn state(factions: Vec<Faction>, systems: Vec<ActiveSystem>, fleets: Vec<Fleet>) -> GameState {
    let mut state = GameState::new(42, 5, GameStatus::Running, "small-default", 1);
    for f in factions {
        state = state.with_faction(f);
    }
    for s in systems {
        state = state.with_system(s);
    }
    for f in fleets {
        state = state.with_fleet(f);
    }
    state
}

fn alpha_home() -> ActiveSystem {
    owned_system(sys_a(), alpha(), vec![empty_planet(planet_a(), 3)])
}

fn alone(stockpiles: ResourceBundle, systems: Vec<ActiveSystem>, fleets: Vec<Fleet>) -> GameState {
    state(vec![faction(alpha(), stockpiles)], systems, fleets)
}

pub fn rich_two_faction_state() -> GameState {
    state(
        vec![faction(alpha(), rich()), faction(beta(), rich())],
        vec![
            alpha_home(),
            owned_system(sys_b(), beta(), vec![empty_planet(planet_b(), 3)]),
        ],
        vec![fleet_at(fleet_a(), alpha(), sys_a())],
    )
}

pub fn idle_state() -> GameState {
    alone(
        rich(),
        vec![owned_system(
            sys_a(),
            alpha(),
            vec![full_planet(planet_a())],
        )],
        vec![],
    )
}

pub fn poor_with_revealed_neutral_neighbour() -> GameState {
    alone(
        poor(),
        vec![alpha_home(), neutral_system(sys_neutral(), vec![])],
        vec![fleet_at(fleet_a(), alpha(), sys_a())],
    )
}

fn two_planet_neutral() -> ActiveSystem {
    neutral_system(
        sys_neutral(),
        vec![empty_planet(planet_n2(), 2), empty_planet(planet_n1(), 2)],
    )
}

pub fn idle_fleet_parked_at_colonisable_neutral() -> GameState {
    alone(
        poor(),
        vec![alpha_home(), two_planet_neutral()],
        vec![fleet_at(fleet_a(), alpha(), sys_neutral())],
    )
}

pub fn two_colonisable_neutrals_state() -> GameState {
    alone(
        poor(),
        vec![
            alpha_home(),
            neutral_system(sys_neutral(), vec![empty_planet(planet_n1(), 2)]),
            neutral_system(sys_neutral2(), vec![empty_planet(planet_m1(), 2)]),
        ],
        vec![
            fleet_at(fleet_a(), alpha(), sys_neutral()),
            fleet_at(fleet_b(), alpha(), sys_neutral2()),
        ],
    )
}

pub fn neutral_taken_by_rival_state() -> GameState {
    state(
        vec![faction(alpha(), poor()), faction(beta(), rich())],
        vec![
            alpha_home(),
            owned_system(sys_neutral(), beta(), vec![empty_planet(planet_n1(), 2)]),
            neutral_system(sys_neutral2(), vec![empty_planet(planet_m1(), 2)]),
        ],
        vec![fleet_at(fleet_b(), alpha(), sys_neutral2())],
    )
}

pub fn energy_starved_build_state() -> GameState {
    alone(
        bundle(0.0, 100.0, 1000.0, 0.0, 0.0),
        vec![alpha_home()],
        vec![],
    )
}

pub fn food_starved_build_state() -> GameState {
    alone(
        bundle(1000.0, 100.0, 0.0, 0.0, 0.0),
        vec![alpha_home()],
        vec![],
    )
}

pub fn comfortable_build_state() -> GameState {
    alone(
        bundle(1000.0, 100.0, 1000.0, 0.0, 0.0),
        vec![alpha_home()],
        vec![],
    )
}

const fn mineral_rich() -> ResourceBundle {
    bundle(1000.0, 5000.0, 1000.0, 1000.0, 0.0)
}

pub fn mineral_rich_no_shipyard_state() -> GameState {
    alone(mineral_rich(), vec![alpha_home()], vec![])
}

pub fn mineral_rich_with_shipyard_and_neutral_state() -> GameState {
    alone(
        mineral_rich(),
        vec![
            shipyard_system(sys_a(), alpha(), planet_a()),
            neutral_system(sys_neutral(), vec![]),
        ],
        vec![],
    )
}

pub fn shipyard_with_fleet_parked_at_colonisable_neutral() -> GameState {
    alone(
        mineral_rich(),
        vec![
            shipyard_system(sys_a(), alpha(), planet_a()),
            two_planet_neutral(),
        ],
        vec![fleet_at(fleet_a(), alpha(), sys_neutral())],
    )
}

pub fn assorted_states() -> Vec<GameState> {
    vec![
        rich_two_faction_state(),
        idle_state(),
        poor_with_revealed_neutral_neighbour(),
        idle_fleet_parked_at_colonisable_neutral(),
        energy_starved_build_state(),
        food_starved_build_state(),
        comfortable_build_state(),
        mineral_rich_no_shipyard_state(),
        mineral_rich_with_shipyard_and_neutral_state(),
        shipyard_with_fleet_parked_at_colonisable_neutral(),
        two_colonisable_neutrals_state(),
        neutral_taken_by_rival_state(),
    ]
}

// === Fog-of-war scenario ====================================================

fn fog_faction(id: FactionId, all: f64, reputation: f64) -> Faction {
    faction(id, bundle(all, all, all, all, all)).with_reputation(reputation)
}

fn treaty(
    id: TreatyId,
    kind: TreatyType,
    a: FactionId,
    b: FactionId,
    status: TreatyStatus,
) -> Treaty {
    Treaty {
        id,
        treaty_type: kind,
        parties: vec![a, b],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: 1000,
        status,
    }
}

fn order(id: &str, from: FactionId, to: Option<FactionId>) -> MarketOrder {
    MarketOrder {
        id: MarketOrderId::new(id),
        hub_system: sys_own(),
        faction: from,
        side: MarketSide::Sell,
        resource: PhysicalResource::Minerals,
        quantity: 10.0,
        price: 5.0,
        placed_tick: 0,
        expires_tick: 1000,
        addressee: to,
        status: OrderStatus::Open,
    }
}

/// ALPHA owns `sysOwn`; `sysAdjEnemy` (ENEMY) is one lane hop away; `sysAlly`
/// belongs to GAMMA (active alliance); `sysHiddenEnemy` (ENEMY) has no lane to
/// ALPHA. ENEMY holds distinctive stockpiles and a secret tech.
pub fn fog_scenario() -> GameState {
    let secret = TechId::new("warpDrive");
    let enemy_faction = faction(enemy(), bundle(999.0, 888.0, 777.0, 666.0, 555.0))
        .with_reputation(-0.9)
        .with_tech_progress(BTreeMap::from([(
            secret.clone(),
            TechProgress::new(secret, TechStatus::Unlocked, 0),
        )]));
    let secret_planet = Planet::new(
        pid("planetSecret"),
        Biome::Terran,
        4,
        9999,
        vec![Building::new(
            0,
            BuildingType::Shipyard,
            BuildingStatus::Active,
            0,
        )],
    );
    state(
        vec![
            fog_faction(alpha(), 100.0, 0.5),
            fog_faction(gamma(), 200.0, 0.7),
            enemy_faction,
        ],
        vec![
            owned_system(sys_own(), alpha(), vec![empty_planet(pid("planetOwn"), 3)]),
            system(
                sys_ally(),
                (2, 2),
                Some(gamma()),
                vec![empty_planet(pid("planetAlly"), 2)],
                50,
            ),
            system(
                sys_adj_enemy(),
                (2, 2),
                Some(enemy()),
                vec![empty_planet(pid("planetAdj"), 2)],
                70,
            ),
            system(
                sys_hidden_enemy(),
                (2, 2),
                Some(enemy()),
                vec![secret_planet],
                12345,
            ),
        ],
        vec![
            fleet_of(fleet_own(), alpha(), sys_own(), "cruiser", 3),
            fleet_of(fleet_enemy_adj(), enemy(), sys_adj_enemy(), "cruiser", 9),
            fleet_of(
                fleet_enemy_hidden(),
                enemy(),
                sys_hidden_enemy(),
                "cruiser",
                50,
            ),
        ],
    )
    .with_treaty(treaty(
        treaty_alliance(),
        TreatyType::Alliance,
        alpha(),
        gamma(),
        TreatyStatus::Active,
    ))
    .with_treaty(treaty(
        treaty_third_party(),
        TreatyType::NonAggression,
        gamma(),
        enemy(),
        TreatyStatus::Active,
    ))
    .with_market_order(order("offerToAlpha", enemy(), Some(alpha())))
    .with_market_order(order("offerToEnemy", gamma(), Some(enemy())))
    .with_market_order(order("openOrder", gamma(), None))
}

pub fn fog_scenario_with_proposed_alliance() -> GameState {
    fog_scenario().with_treaty(treaty(
        treaty_alliance(),
        TreatyType::Alliance,
        alpha(),
        gamma(),
        TreatyStatus::Proposed,
    ))
}

/// The only lane: `sysOwn` <-> `sysAdjEnemy`.
pub fn fog_adjacency() -> SystemAdjacency {
    SystemAdjacency::of(BTreeMap::from([
        (sys_own(), vec![sys_adj_enemy()]),
        (sys_adj_enemy(), vec![sys_own()]),
    ]))
}

/// Every system adjacent to every other: the bot-policy tests are about what a
/// bot does with what it sees, not about fog.
pub fn fully_connected(state: &GameState) -> SystemAdjacency {
    let ids: Vec<SystemId> = state.systems.keys().cloned().collect();
    SystemAdjacency::of(
        ids.iter()
            .map(|from| {
                let others = ids.iter().filter(|to| *to != from).cloned().collect();
                (from.clone(), others)
            })
            .collect(),
    )
}

/// `faction`'s view of `state` with every system in sensor range.
pub fn project(state: &GameState, faction: &FactionId) -> WorldView {
    WorldViewBuilder::build(state, &fully_connected(state), faction, &[])
        .expect("the faction is in the state")
}
