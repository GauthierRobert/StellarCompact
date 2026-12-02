//! Match scenarios built from the procedural galaxy, mirroring the builders in
//! `fixtures/OrchestratorReferenceDump.java` (themselves the Java
//! `GalaxyMatchScenario` / `ThreeAgentHourMatchTest` / `AggressiveMatchTest`
//! shapes). `tests/matches.rs` asserts they equal the JVM-built ones.

use std::collections::BTreeMap;

use stellar_engine::config::BalanceProfile;
use stellar_engine::map::{LaneNetwork, LaneNetworkBuilder};
use stellar_engine::state::{
    ActiveSystem, Biome, Coords, Faction, FactionId, Fleet, FleetId, FleetStance, GameState,
    GameStatus, Planet, PlanetId, ResourceBundle, Ship, SystemId,
};
use stellar_galaxy::lane::LaneGraph;
use stellar_galaxy::star::{Cell, GameSeed, StarId};
use stellar_orchestrator::promotion::{PromotionService, SystemAddress};
use stellar_orchestrator::view::SystemAdjacency;

/// A ready-to-run match.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub initial: GameState,
    pub network: LaneNetwork,
    /// The `add_lane` calls, in order.
    pub lane_calls: Vec<(SystemId, SystemId, i32)>,
    pub adjacency: SystemAdjacency,
    pub adjacency_map: BTreeMap<SystemId, Vec<SystemId>>,
}

impl Scenario {
    pub fn profile() -> BalanceProfile {
        BalanceProfile::small_default()
    }
}

/// Records lane calls while building the network.
struct Lanes {
    builder: LaneNetworkBuilder,
    calls: Vec<(SystemId, SystemId, i32)>,
}

impl Lanes {
    fn new() -> Self {
        Self {
            builder: LaneNetwork::builder(),
            calls: Vec::new(),
        }
    }

    fn add(&mut self, a: &SystemId, b: &SystemId, length: i32) {
        let builder = std::mem::replace(&mut self.builder, LaneNetwork::builder());
        self.builder = builder
            .add_lane(a.clone(), b.clone(), length)
            .expect("valid lane");
        self.calls.push((a.clone(), b.clone(), length));
    }

    fn adjacent(&self, a: &SystemId, b: &SystemId) -> bool {
        self.calls
            .iter()
            .any(|(x, y, _)| (x == a && y == b) || (x == b && y == a))
    }

    fn finish(self, initial: GameState) -> Scenario {
        let network = self.builder.build();
        let adjacency_map: BTreeMap<SystemId, Vec<SystemId>> = initial
            .systems
            .keys()
            .map(|id| (id.clone(), network.neighbours(id).cloned().collect()))
            .collect();
        Scenario {
            adjacency: SystemAdjacency::from_network(&network, initial.systems.keys()),
            adjacency_map,
            initial,
            network,
            lane_calls: self.calls,
        }
    }
}

fn lane_graph(seed: i64, cell_max: i32) -> LaneGraph {
    let seed = GameSeed::new(seed);
    let mut stars = Vec::new();
    for cx in 0..=cell_max {
        for cy in 0..=cell_max {
            stars.extend(stellar_galaxy::starfield::generate(seed, Cell::new(cx, cy)));
        }
    }
    stars.sort_by_key(|s| s.id.get());
    stellar_galaxy::lane::generate(seed, &stars).expect("region yields a lane graph")
}

/// Breadth-first hop count from `from` to `to`, capped at `limit`.
fn hops(graph: &LaneGraph, from: StarId, to: StarId, limit: i32) -> i32 {
    if from == to {
        return 0;
    }
    let mut seen = BTreeMap::from([(from.get(), 0)]);
    let mut frontier = vec![from];
    while !frontier.is_empty() {
        let mut next = Vec::new();
        for node in frontier {
            let d = seen[&node.get()];
            if d >= limit {
                continue;
            }
            for nb in graph.neighbours(node) {
                if nb == to {
                    return d + 1;
                }
                if let std::collections::btree_map::Entry::Vacant(slot) = seen.entry(nb.get()) {
                    slot.insert(d + 1);
                    next.push(nb);
                }
            }
        }
        frontier = next;
    }
    limit
}

/// Homes at least two hops apart (first fit over ascending star id), padded
/// with the lowest remaining ids if the region is too dense.
fn homes(graph: &LaneGraph, count: usize) -> Vec<StarId> {
    let mut ids: Vec<StarId> = graph.star_ids().to_vec();
    ids.sort_by_key(|s| s.get());
    let mut homes = vec![ids[0]];
    for &candidate in &ids {
        if homes.len() == count {
            break;
        }
        if !homes.contains(&candidate) && homes.iter().all(|&h| hops(graph, h, candidate, 2) >= 2) {
            homes.push(candidate);
        }
    }
    for &candidate in &ids {
        if homes.len() == count {
            break;
        }
        if !homes.contains(&candidate) {
            homes.push(candidate);
        }
    }
    homes
}

fn faction(id: &FactionId) -> Faction {
    Faction::new(
        id.clone(),
        format!("Sovereign-{id}"),
        0.0,
        ResourceBundle::new(5000.0, 5000.0, 5000.0, 5000.0, 100.0),
        BTreeMap::new(),
    )
}

fn fleet(
    id: String,
    owner: &FactionId,
    at: &SystemId,
    stance: FleetStance,
    spec: &str,
    n: i32,
) -> Fleet {
    Fleet::stationed(
        FleetId::new(id),
        owner.clone(),
        at.clone(),
        stance,
        vec![Ship::new(spec, n)],
    )
}

fn empty_state(seed: i64) -> GameState {
    GameState::new(seed, 0, GameStatus::Running, "small-default", 1)
}

fn name_len(id: &SystemId) -> i64 {
    i64::try_from(id.as_str().len()).unwrap()
}

/// `seats` homes chained by lanes, each with one planet-less neutral neighbour
/// and a scout parked at home. Two seats is the Java `GalaxyMatchScenario`.
pub fn galaxy_chain(seed: i64, cell_max: i32, seats: &[FactionId]) -> Scenario {
    let graph = lane_graph(seed, cell_max);
    let homes = homes(&graph, seats.len());
    let home_ids: Vec<SystemId> = homes
        .iter()
        .map(|&s| SystemAddress::to_system_id(s))
        .collect();
    let promotion = PromotionService::new();

    let mut lanes = Lanes::new();
    for lane in graph.lanes() {
        let a = SystemAddress::to_system_id(lane.a());
        let b = SystemAddress::to_system_id(lane.b());
        if home_ids.contains(&a) && home_ids.contains(&b) {
            lanes.add(&a, &b, i32::try_from(lane.length_ticks()).unwrap());
        }
    }
    for i in 0..homes.len().saturating_sub(1) {
        let len = hops(&graph, homes[i], homes[i + 1], 8).max(1);
        lanes.add(&home_ids[i], &home_ids[i + 1], len);
    }
    let mut state = empty_state(seed);
    for (id, home) in seats.iter().zip(&home_ids) {
        state.put_faction(faction(id));
        state.put_system(promotion.promote(seed, home, id).expect("home is a star"));
        let neutral = SystemId::new(format!("neutral-near-{id}"));
        state.put_system(ActiveSystem {
            name: format!("neutral-{neutral}"),
            coords: Coords::new(name_len(&neutral), 7),
            id: neutral.clone(),
            owner: None,
            planets: Vec::new(),
            population: 0,
            loyalty: 1.0,
        });
        lanes.add(home, &neutral, 1);
        state.put_fleet(fleet(
            format!("fleet-{id}"),
            id,
            home,
            FleetStance::Balanced,
            "scout",
            1,
        ));
    }
    lanes.finish(state)
}

/// Homes plus every lane neighbour of a home promoted as a neutral *with*
/// planets; a scout at each home and a freighter parked at its lowest-id
/// neutral neighbour, so colonisation happens.
pub fn frontier(seed: i64, cell_max: i32, seats: &[FactionId]) -> Scenario {
    let graph = lane_graph(seed, cell_max);
    let homes = homes(&graph, seats.len());
    let home_ids: Vec<SystemId> = homes
        .iter()
        .map(|&s| SystemAddress::to_system_id(s))
        .collect();
    let promotion = PromotionService::new();

    let mut state = empty_state(seed);
    for (id, home) in seats.iter().zip(&home_ids) {
        state.put_faction(faction(id));
        state.put_system(promotion.promote(seed, home, id).expect("home is a star"));
    }
    for (i, id) in seats.iter().enumerate() {
        let mut neighbours: Vec<StarId> = graph.neighbours(homes[i]).collect();
        neighbours.sort_by_key(|s| s.get());
        let mut first_neutral = None;
        for nb in neighbours {
            let sid = SystemAddress::to_system_id(nb);
            if home_ids.contains(&sid) {
                continue;
            }
            if !state.systems.contains_key(&sid) {
                let mut promoted = promotion
                    .promote(seed, &sid, id)
                    .expect("neighbour is a star");
                promoted.owner = None;
                state.put_system(promoted);
            }
            first_neutral.get_or_insert(sid);
        }
        state.put_fleet(fleet(
            format!("fleet-{id}"),
            id,
            &home_ids[i],
            FleetStance::Balanced,
            "scout",
            2,
        ));
        if let Some(neutral) = first_neutral {
            state.put_fleet(fleet(
                format!("fleet-{id}-colony"),
                id,
                &neutral,
                FleetStance::Defensive,
                "freighter",
                1,
            ));
        }
    }
    let mut lanes = Lanes::new();
    for lane in graph.lanes() {
        let a = SystemAddress::to_system_id(lane.a());
        let b = SystemAddress::to_system_id(lane.b());
        if state.systems.contains_key(&a) && state.systems.contains_key(&b) {
            lanes.add(&a, &b, i32::try_from(lane.length_ticks()).unwrap());
        }
    }
    for i in 0..homes.len().saturating_sub(1) {
        if !lanes.adjacent(&home_ids[i], &home_ids[i + 1]) {
            let len = hops(&graph, homes[i], homes[i + 1], 8).max(1);
            lanes.add(&home_ids[i], &home_ids[i + 1], len);
        }
    }
    lanes.finish(state)
}

pub fn aggressor() -> FactionId {
    FactionId::new("aggressor")
}
pub fn victim() -> FactionId {
    FactionId::new("victim")
}
pub fn victim_home() -> SystemId {
    SystemId::new("sysVictimHome")
}

/// Two adjacent homes; the aggressor has 12 corvettes against one scout.
pub fn duel(seed: i64) -> Scenario {
    let a_home = SystemId::new("sysAggressorHome");
    let v_home = victim_home();
    let home = |id: &SystemId, owner: FactionId, planet: &str, slots: i32| ActiveSystem {
        name: format!("name-{id}"),
        coords: Coords::new(name_len(id), 3),
        id: id.clone(),
        owner: Some(owner),
        planets: vec![Planet::new(
            PlanetId::new(planet),
            Biome::Terran,
            slots,
            100,
            Vec::new(),
        )],
        population: 100,
        loyalty: 1.0,
    };
    let state = empty_state(seed)
        .with_faction(faction(&aggressor()))
        .with_faction(faction(&victim()))
        .with_system(home(&a_home, aggressor(), "planetAggressor", 3))
        .with_system(home(&v_home, victim(), "planetVictim", 2))
        .with_fleet(fleet(
            "fleetAggressor".into(),
            &aggressor(),
            &a_home,
            FleetStance::Aggressive,
            "corvette",
            12,
        ))
        .with_fleet(fleet(
            "fleetVictim".into(),
            &victim(),
            &v_home,
            FleetStance::Aggressive,
            "scout",
            1,
        ));
    let mut lanes = Lanes::new();
    lanes.add(&a_home, &v_home, 1);
    lanes.finish(state)
}
