//! A representative snapshot and agent response.
//!
//! Their JSON wire form and canonical hash were recorded from the original JVM
//! engine, which makes them the anchors of the cross-implementation parity
//! tests.

use std::collections::BTreeMap;

use super::table;
use crate::action::{
    Action, AgentResponse, AttackTarget, BlockadeTarget, EspionageOperation, Message,
};
use crate::state::{
    ActiveSystem, Biome, Building, BuildingStatus, BuildingType, Coords, Faction, FactionId, Fleet,
    FleetId, FleetStance, GameState, GameStatus, MarketOrder, MarketOrderId, MarketSide,
    OrderStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Route, RouteId, RouteKind,
    RouteStatus, Ship, SystemId, TechId, TechProgress, TechStatus, Treaty, TreatyId, TreatyStatus,
    TreatyType,
};

/// Two factions at war, an owned system with a planet and buildings, a neutral
/// system, a parked and an en-route fleet, a treaty, a route, a market order and
/// tech progress.
///
/// # Panics
/// Never: the two factions are distinct.
#[must_use]
pub fn game_state() -> GameState {
    let f_a = FactionId::new("faction-A");
    let f_b = FactionId::new("faction-B");
    let home = SystemId::new("sys-home");
    let frontier = SystemId::new("sys-frontier");

    let tech = |id: &str, status, progress| {
        let id = TechId::new(id);
        (id.clone(), TechProgress::new(id, status, progress))
    };
    let faction_a = Faction::new(
        f_a.clone(),
        "Aurelian Concord",
        12.5,
        ResourceBundle::new(100.0, 80.0, 60.0, 20.0, 5.0),
        BTreeMap::from([
            tech("improvedExtraction", TechStatus::Unlocked, 0),
            tech("capitalDoctrine", TechStatus::Researching, 3),
        ]),
    );
    let faction_b = Faction::new(
        f_b.clone(),
        "Vael Hegemony",
        -4.0,
        ResourceBundle::new(40.0, 200.0, 10.0, 0.0, 0.0),
        BTreeMap::new(),
    );

    let cradle = Planet::new(
        PlanetId::new("planet-cradle"),
        Biome::Oceanic,
        4,
        12_000,
        vec![
            Building::new(0, BuildingType::Farm, BuildingStatus::Active, 0),
            Building::new(
                1,
                BuildingType::Shipyard,
                BuildingStatus::UnderConstruction,
                2,
            ),
        ],
    );
    let home_system = ActiveSystem {
        id: home.clone(),
        name: "Home Reach".to_owned(),
        coords: Coords::new(10, -7),
        owner: Some(f_a.clone()),
        planets: vec![cradle],
        population: 12_000,
        loyalty: 1.0,
    };
    let frontier_system = ActiveSystem {
        id: frontier.clone(),
        name: "Cold Verge".to_owned(),
        coords: Coords::new(33, 4),
        owner: None,
        planets: Vec::new(),
        population: 0,
        loyalty: 1.0,
    };

    let parked = Fleet::stationed(
        FleetId::new("fleet-1"),
        f_a.clone(),
        home.clone(),
        FleetStance::Defensive,
        vec![Ship::new("corvette", 6), Ship::new("scout", 1)],
    );
    let en_route = Fleet {
        id: FleetId::new("fleet-2"),
        owner: f_a.clone(),
        location: None,
        enroute_path: Some(vec![home.clone(), frontier.clone()]),
        stance: FleetStance::Aggressive,
        ships: vec![Ship::new("cruiser", 3)],
        eta_ticks: None,
    };

    let treaty = Treaty {
        id: TreatyId::new("treaty-1"),
        treaty_type: TreatyType::NonAggression,
        parties: vec![f_a.clone(), f_b.clone()],
        terms: table([("duration", "50".to_owned())]),
        signed_tick: 5,
        expires_tick: 55,
        status: TreatyStatus::Active,
    };
    let route = Route {
        id: RouteId::new("route-1"),
        owner: f_a.clone(),
        system_a: home.clone(),
        system_b: frontier,
        kind: RouteKind::Commercial,
        resources: vec![PhysicalResource::Minerals, PhysicalResource::Energy],
        volume: 12.0,
        status: RouteStatus::Active,
    };
    let order = MarketOrder {
        id: MarketOrderId::new("order-1"),
        hub_system: home,
        faction: f_b.clone(),
        side: MarketSide::Buy,
        resource: PhysicalResource::Food,
        quantity: 50.0,
        price: 3.25,
        placed_tick: 7,
        expires_tick: 20,
        addressee: Some(f_a.clone()),
        status: OrderStatus::Open,
    };

    let state = GameState::new(987_654_321, 7, GameStatus::Running, "small-default", 1)
        .with_faction(faction_a)
        .with_faction(faction_b)
        .with_system(home_system)
        .with_system(frontier_system)
        .with_fleet(parked)
        .with_fleet(en_route)
        .with_treaty(treaty)
        .with_route(route)
        .with_market_order(order);
    match state.with_war(f_b, f_a, 3) {
        Ok(state) => state,
        Err(e) => panic!("{e}"),
    }
}

/// One action of every known variant (both shapes of each polymorphic target),
/// in a fixed order, as an agent would submit them.
#[must_use]
pub fn actions() -> Vec<Action> {
    let f_b = FactionId::new("faction-B");
    let home = SystemId::new("sys-home");
    let frontier = SystemId::new("sys-frontier");
    let fleet = FleetId::new("fleet-1");
    let planet = PlanetId::new("planet-cradle");
    vec![
        Action::Explore {
            target_system: frontier.clone(),
        },
        Action::Colonize {
            planet: planet.clone(),
            via_fleet: fleet.clone(),
        },
        Action::Build {
            planet: planet.clone(),
            slot: 2,
            building_type: BuildingType::Shipyard,
        },
        Action::Research {
            tech_id: TechId::new("improvedExtraction"),
        },
        Action::Terraform { planet },
        Action::BuildFleet {
            system: home.clone(),
            ship_spec: "cruiser".to_owned(),
        },
        Action::MoveFleet {
            fleet: fleet.clone(),
            path: vec![home.clone(), frontier.clone()],
            destination: frontier.clone(),
        },
        Action::EstablishRoute {
            system_a: home,
            system_b: frontier.clone(),
            kind: RouteKind::Commercial,
            resources: vec![PhysicalResource::Minerals, PhysicalResource::Energy],
            volume: 12.0,
        },
        Action::SendMessage {
            to: f_b.clone(),
            text: "Trade?".to_owned(),
        },
        Action::ProposeTrade {
            to: f_b.clone(),
            give: ResourceBundle::new(10.0, 0.0, 0.0, 0.0, 0.0),
            receive: ResourceBundle::new(0.0, 8.0, 0.0, 0.0, 0.0),
            expires_in: Some(5),
        },
        Action::AcceptTrade {
            offer_id: MarketOrderId::new("offer-1"),
        },
        Action::DeclineTrade {
            offer_id: MarketOrderId::new("offer-2"),
        },
        Action::WithdrawTrade {
            offer_id: MarketOrderId::new("offer-3"),
        },
        Action::ProposeTreaty {
            to: f_b.clone(),
            treaty_type: TreatyType::NonAggression,
            terms: table([("clause", "no-raid".to_owned())]),
            duration: Some(50),
        },
        Action::AcceptTreaty {
            treaty_id: TreatyId::new("treaty-1"),
        },
        Action::DeclineTreaty {
            treaty_id: TreatyId::new("treaty-2"),
        },
        Action::BreakTreaty {
            treaty_id: TreatyId::new("treaty-3"),
        },
        Action::Tribute {
            to: f_b.clone(),
            resources: ResourceBundle::new(0.0, 0.0, 5.0, 0.0, 0.0),
        },
        Action::DemandTribute {
            from: f_b.clone(),
            resources: ResourceBundle::new(0.0, 0.0, 0.0, 3.0, 0.0),
            or_else: Some("or war".to_owned()),
        },
        Action::DeclareWar {
            target: f_b.clone(),
        },
        Action::Attack {
            fleet: fleet.clone(),
            target: AttackTarget::System {
                system: frontier.clone(),
            },
        },
        Action::Attack {
            fleet: fleet.clone(),
            target: AttackTarget::Fleet {
                fleet: FleetId::new("enemy-fleet"),
            },
        },
        Action::Blockade {
            fleet: fleet.clone(),
            target: BlockadeTarget::Route {
                route: RouteId::new("route-1"),
            },
        },
        Action::Blockade {
            fleet: fleet.clone(),
            target: BlockadeTarget::System { system: frontier },
        },
        Action::Raid {
            fleet,
            route_id: RouteId::new("route-2"),
        },
        Action::Espionage {
            target: f_b,
            operation_type: EspionageOperation::StealIntel,
        },
        Action::hold(),
    ]
}

/// A `PlaceOrder`, the one action added after the reference vectors were
/// recorded (so it is kept out of [`actions`], whose hash is pinned to them).
#[must_use]
pub fn place_order() -> Action {
    Action::PlaceOrder {
        hub: SystemId::new("sys-hub"),
        side: crate::state::MarketSide::Sell,
        resource: crate::state::PhysicalResource::Minerals,
        quantity: 20.0,
        price: 1.5,
        expires_in: Some(12),
    }
}

/// [`actions`] wrapped in a current-schema response with two messages.
#[must_use]
pub fn agent_response() -> AgentResponse {
    AgentResponse::now(
        vec![
            Message::new(FactionId::new("faction-B"), "Greetings from faction A."),
            Message::new(FactionId::new("faction-A"), "Note to self."),
        ],
        actions(),
    )
}

/// [`agent_response`] plus the three edge shapes the reference vectors cover:
/// a trade with no expiry, a demand with no stated consequence, and an action
/// of an unknown type (`WarpJump`).
#[must_use]
pub fn agent_response_with_edge_cases() -> AgentResponse {
    let f_b = FactionId::new("faction-B");
    let mut response = agent_response();
    response.actions.extend([
        Action::ProposeTrade {
            to: f_b.clone(),
            give: ResourceBundle::new(1.5, 0.0, 0.0, 0.0, 0.0),
            receive: ResourceBundle::new(0.0, 8.0, 0.0, 0.0, 0.0),
            expires_in: None,
        },
        Action::DemandTribute {
            from: f_b,
            resources: ResourceBundle::new(0.0, 0.0, 0.0, 3.0, 0.0),
            or_else: None,
        },
        Action::unknown("WarpJump"),
    ]);
    response
}
