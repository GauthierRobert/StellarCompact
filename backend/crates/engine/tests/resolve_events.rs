//! The public-event stream: what each step announces, in which order, and how
//! an event looks on the wire.

use std::collections::BTreeMap;

use stellar_engine::action::{Action, AttackTarget};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{PublicEvent, ResolveResult, Resolver, SubmittedAction};
use stellar_engine::state::{
    ActiveSystem, Biome, Coords, Faction, FactionId, Fleet, FleetId, FleetStance, GameState,
    GameStatus, PhysicalResource, Planet, PlanetId, ResourceBundle, Route, RouteId, RouteKind,
    RouteStatus, Ship, SystemId, TechId, TechProgress, TechStatus, Treaty, TreatyId, TreatyStatus,
    TreatyType,
};
use stellar_engine::testkit::resolve::{alpha, beta, gamma};

const TICK: i64 = 9;
const SEED: i64 = 123;

fn target() -> SystemId {
    SystemId::new("target-sys")
}
fn endpoint() -> SystemId {
    SystemId::new("endpoint-sys")
}
fn rear_a() -> SystemId {
    SystemId::new("rear-a-sys")
}
fn rear_b() -> SystemId {
    SystemId::new("rear-b-sys")
}
fn strike() -> FleetId {
    FleetId::new("alpha-strike")
}
fn betas_route() -> RouteId {
    RouteId::new("betas-route")
}
fn pact() -> TreatyId {
    TreatyId::new("alpha-beta-alliance")
}

fn small() -> BalanceProfile {
    BalanceProfile::small_default()
}

fn small_no_lifecycle() -> BalanceProfile {
    let mut p = small();
    p.victory.condition_enabled = false;
    p.victory.elimination_enabled = false;
    p
}

fn faction(id: FactionId) -> Faction {
    let name = format!("F-{id}");
    Faction::new(
        id,
        name,
        0.0,
        ResourceBundle::new(1000.0, 1000.0, 1000.0, 1000.0, 1000.0),
        BTreeMap::new(),
    )
}

fn system(
    id: SystemId,
    name: &str,
    at: i64,
    owner: Option<FactionId>,
    planets: Vec<Planet>,
) -> ActiveSystem {
    ActiveSystem {
        id,
        name: name.to_owned(),
        coords: Coords::new(at, at),
        owner,
        planets,
        population: 0,
        loyalty: 1.0,
    }
}

fn scenario_state() -> GameState {
    GameState::new(SEED, TICK, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha()))
        .with_faction(faction(beta()))
        .with_faction(faction(gamma()))
        .with_system(system(target(), "Target", 2, Some(beta()), Vec::new()))
        .with_system(system(endpoint(), "Endpoint", 3, Some(alpha()), Vec::new()))
        // Beta's hinterland: its route runs between two worlds the strike
        // does not reach, so it is still serviceable when the raid lands.
        .with_system(system(rear_a(), "Rear A", 4, Some(beta()), Vec::new()))
        .with_system(system(rear_b(), "Rear B", 5, Some(beta()), Vec::new()))
        .with_fleet(Fleet::stationed(
            strike(),
            alpha(),
            target(),
            FleetStance::Aggressive,
            vec![Ship::new("corvette", 5)],
        ))
        .with_treaty(Treaty {
            id: pact(),
            treaty_type: TreatyType::Alliance,
            parties: vec![alpha(), beta()],
            terms: BTreeMap::new(),
            signed_tick: 1,
            expires_tick: i64::MAX,
            status: TreatyStatus::Active,
        })
        .with_route(Route {
            id: betas_route(),
            owner: beta(),
            system_a: rear_a(),
            system_b: rear_b(),
            kind: RouteKind::Commercial,
            resources: vec![PhysicalResource::Minerals],
            volume: 100.0,
            status: RouteStatus::Active,
        })
}

fn batch() -> Vec<SubmittedAction> {
    vec![
        SubmittedAction::new(alpha(), Action::DeclareWar { target: beta() }, 0),
        SubmittedAction::new(alpha(), Action::BreakTreaty { treaty_id: pact() }, 1),
        SubmittedAction::new(
            alpha(),
            Action::Attack {
                fleet: strike(),
                target: AttackTarget::System { system: target() },
            },
            2,
        ),
        SubmittedAction::new(
            alpha(),
            Action::EstablishRoute {
                system_a: endpoint(),
                system_b: target(),
                kind: RouteKind::Commercial,
                resources: vec![PhysicalResource::Minerals],
                volume: 5.0,
            },
            3,
        ),
        SubmittedAction::new(
            gamma(),
            Action::Raid {
                fleet: FleetId::new("gamma-raider"),
                route_id: betas_route(),
            },
            0,
        ),
    ]
}

fn resolve(state: GameState, batch: &[SubmittedAction], profile: &BalanceProfile) -> ResolveResult {
    Resolver::resolve_result(state, batch, profile, SEED, &LaneNetwork::default())
}

fn single<'a>(events: &'a [PublicEvent], kind: &str) -> &'a PublicEvent {
    let matches: Vec<_> = events.iter().filter(|e| e.event_type() == kind).collect();
    assert_eq!(
        matches.len(),
        1,
        "expected exactly one {kind} in {events:?}"
    );
    matches[0]
}

fn types(events: &[PublicEvent]) -> Vec<&'static str> {
    events.iter().map(PublicEvent::event_type).collect()
}

#[test]
fn emits_the_expected_events_with_spec_matching_payloads() {
    let result = resolve(scenario_state(), &batch(), &small());
    let events = &result.events;
    assert!(events.iter().all(|e| e.tick() == TICK));

    let war = single(events, "WarDeclared");
    assert_eq!(war.parties(), vec![alpha(), beta()]);
    assert_eq!(war.system_id(), None);
    assert!(matches!(war, PublicEvent::WarDeclared { .. }));

    let broken = single(events, "TreatyBroken");
    assert_eq!(broken.parties(), vec![alpha(), beta()]);
    assert_eq!(broken.system_id(), None);

    let battle = single(events, "BattleResolved");
    assert_eq!(battle.parties(), vec![alpha(), beta()]);
    assert_eq!(battle.system_id(), Some(&target()));

    let captured = single(events, "SystemCaptured");
    assert_eq!(captured.parties(), vec![alpha()]);
    assert_eq!(captured.system_id(), Some(&target()));
    assert_eq!(result.state.systems[&target()].owner, Some(alpha()));

    let raided = single(events, "RouteRaided");
    assert_eq!(raided.parties(), vec![gamma(), beta()]);
    assert_eq!(raided.system_id(), None);

    let established = single(events, "RouteEstablished");
    assert_eq!(established.parties(), vec![alpha()]);
    assert_eq!(established.system_id(), Some(&endpoint()));
}

#[test]
fn accepting_an_alliance_emits_both_treaty_signed_and_alliance_formed() {
    let proposed_id = TreatyId::new("proposed-alliance");
    let state = scenario_state().with_treaty(Treaty {
        id: proposed_id.clone(),
        treaty_type: TreatyType::Alliance,
        parties: vec![alpha(), gamma()],
        terms: BTreeMap::new(),
        signed_tick: TICK,
        expires_tick: i64::MAX,
        status: TreatyStatus::Proposed,
    });
    let b = vec![SubmittedAction::new(
        gamma(),
        Action::AcceptTreaty {
            treaty_id: proposed_id,
        },
        0,
    )];
    let result = resolve(state, &b, &small());
    assert_eq!(
        single(&result.events, "TreatySigned").parties(),
        vec![alpha(), gamma()]
    );
    assert_eq!(
        single(&result.events, "AllianceFormed").parties(),
        vec![alpha(), gamma()]
    );
}

#[test]
fn events_are_ordered_by_resolution_step_and_are_append_only() {
    let events = resolve(scenario_state(), &batch(), &small_no_lifecycle()).events;
    assert_eq!(
        types(&events),
        vec![
            "WarDeclared",
            "TreatyBroken",
            "BattleResolved",
            "SystemCaptured",
            "RouteRaided",
            "RouteEstablished"
        ]
    );
}

#[test]
fn event_stream_is_deterministic_per_seed() {
    let a = resolve(scenario_state(), &batch(), &small()).events;
    let b = resolve(scenario_state(), &batch(), &small()).events;
    assert_eq!(a, b);
}

#[test]
fn bare_resolve_still_returns_state_and_events_do_not_perturb_it() {
    let bare = Resolver::resolve(
        scenario_state(),
        &batch(),
        &small(),
        SEED,
        &LaneNetwork::default(),
    );
    let result = resolve(scenario_state(), &batch(), &small());
    assert_eq!(bare, result.state);
    assert!(!result.events.is_empty());
}

#[test]
fn a_quiet_tick_emits_no_events() {
    let events = resolve(scenario_state(), &[], &small_no_lifecycle()).events;
    assert!(events.is_empty());
}

fn neutral() -> SystemId {
    SystemId::new("neutral-sys")
}
fn neutral_planet() -> PlanetId {
    PlanetId::new("neutral-planet")
}
fn colony_fleet() -> FleetId {
    FleetId::new("alpha-colony")
}
fn beta_home() -> SystemId {
    SystemId::new("beta-home")
}

fn milestone_state() -> GameState {
    let extraction = TechId::new("improvedExtraction");
    let mut a = faction(alpha());
    a.tech_progress.insert(
        extraction.clone(),
        TechProgress::new(extraction, TechStatus::Researching, 4),
    );
    GameState::new(SEED, TICK, GameStatus::Running, "small-default", 1)
        .with_faction(a)
        .with_faction(faction(beta()))
        .with_faction(faction(gamma()))
        .with_system(system(
            neutral(),
            "Neutral",
            5,
            None,
            vec![Planet::new(
                neutral_planet(),
                Biome::Terran,
                3,
                0,
                Vec::new(),
            )],
        ))
        .with_system(system(
            beta_home(),
            "Beta Home",
            9,
            Some(beta()),
            Vec::new(),
        ))
        .with_fleet(Fleet::stationed(
            colony_fleet(),
            alpha(),
            neutral(),
            FleetStance::Defensive,
            vec![Ship::new("freighter", 1)],
        ))
}

fn explore(system: SystemId) -> Action {
    Action::Explore {
        target_system: system,
    }
}

fn colonize() -> Action {
    Action::Colonize {
        planet: neutral_planet(),
        via_fleet: colony_fleet(),
    }
}

#[test]
fn emits_colony_founded_first_contact_and_tech_unlocked_in_resolution_step_order() {
    let b = vec![
        SubmittedAction::new(alpha(), explore(beta_home()), 0),
        SubmittedAction::new(alpha(), colonize(), 1),
    ];
    let events = resolve(milestone_state(), &b, &small_no_lifecycle()).events;

    let contact = single(&events, "FirstContact");
    assert_eq!(contact.parties(), vec![alpha(), beta()]);
    assert_eq!(contact.system_id(), Some(&beta_home()));
    assert_eq!(contact.tick(), TICK);

    let unlocked = single(&events, "TechUnlocked");
    assert_eq!(unlocked.parties(), vec![alpha()]);
    assert_eq!(unlocked.tech_id(), Some("improvedExtraction"));
    assert_eq!(unlocked.system_id(), None);

    let founded = single(&events, "ColonyFounded");
    assert_eq!(founded.parties(), vec![alpha()]);
    assert_eq!(founded.system_id(), Some(&neutral()));

    assert_eq!(
        types(&events),
        vec!["FirstContact", "TechUnlocked", "ColonyFounded"]
    );
}

#[test]
fn first_contact_fires_only_once_across_repeated_explores() {
    let first = vec![SubmittedAction::new(alpha(), explore(beta_home()), 0)];
    let after_first = resolve(milestone_state(), &first, &small_no_lifecycle());
    assert_eq!(
        types(&after_first.events)
            .iter()
            .filter(|t| **t == "FirstContact")
            .count(),
        1
    );
    let after_second = resolve(after_first.state, &first, &small_no_lifecycle());
    assert!(!types(&after_second.events).contains(&"FirstContact"));
}

#[test]
fn exploring_an_unowned_system_emits_no_first_contact() {
    let b = vec![SubmittedAction::new(alpha(), explore(neutral()), 0)];
    let events = resolve(milestone_state(), &b, &small_no_lifecycle()).events;
    assert!(!types(&events).contains(&"FirstContact"));
}

#[test]
fn milestone_event_stream_is_deterministic_per_seed() {
    let b = vec![
        SubmittedAction::new(alpha(), explore(beta_home()), 0),
        SubmittedAction::new(alpha(), colonize(), 1),
    ];
    let a = resolve(milestone_state(), &b, &small_no_lifecycle()).events;
    let c = resolve(milestone_state(), &b, &small_no_lifecycle()).events;
    assert_eq!(a, c);
}

// ===== wire form ============================================================

#[test]
fn wire_form_is_type_parties_system_tick() {
    let captured = PublicEvent::SystemCaptured {
        new_owner: alpha(),
        system: target(),
        tick: 7,
    };
    let json = serde_json::to_value(&captured).expect("serialise");
    assert_eq!(
        json,
        serde_json::json!({
            "type": "SystemCaptured",
            "parties": ["alpha"],
            "systemId": "target-sys",
            "tick": 7
        })
    );
    assert_eq!(
        serde_json::from_value::<PublicEvent>(json).expect("deserialise"),
        captured
    );

    let war = PublicEvent::WarDeclared {
        declarer: alpha(),
        target: beta(),
        tick: 2,
    };
    assert_eq!(
        serde_json::to_value(&war).expect("serialise"),
        serde_json::json!({ "type": "WarDeclared", "parties": ["alpha", "beta"], "tick": 2 })
    );

    let tech = PublicEvent::TechUnlocked {
        faction: gamma(),
        tech_id: "shielding".to_owned(),
        tick: 3,
    };
    assert_eq!(
        serde_json::to_value(&tech).expect("serialise"),
        serde_json::json!({
            "type": "TechUnlocked",
            "parties": ["gamma"],
            "tick": 3,
            "techId": "shielding"
        })
    );
}

#[test]
fn every_event_kind_round_trips_through_the_wire_form() {
    let events = vec![
        PublicEvent::WarDeclared {
            declarer: alpha(),
            target: beta(),
            tick: 1,
        },
        PublicEvent::TreatySigned {
            signatories: vec![alpha(), beta()],
            tick: 1,
        },
        PublicEvent::TreatyBroken {
            signatories: vec![alpha(), beta(), gamma()],
            tick: 1,
        },
        PublicEvent::AllianceFormed {
            signatories: vec![alpha(), gamma()],
            tick: 1,
        },
        PublicEvent::SystemCaptured {
            new_owner: alpha(),
            system: target(),
            tick: 1,
        },
        PublicEvent::BattleResolved {
            attacker: alpha(),
            defender: beta(),
            system: Some(target()),
            tick: 1,
        },
        PublicEvent::BattleResolved {
            attacker: alpha(),
            defender: beta(),
            system: None,
            tick: 1,
        },
        PublicEvent::RouteEstablished {
            owner: alpha(),
            endpoint: endpoint(),
            tick: 1,
        },
        PublicEvent::RouteRaided {
            raider: gamma(),
            victim: beta(),
            tick: 1,
        },
        PublicEvent::FactionEliminated {
            faction: beta(),
            tick: 1,
        },
        PublicEvent::VictoryAchieved {
            winner: alpha(),
            tick: 1,
        },
        PublicEvent::ColonyFounded {
            coloniser: alpha(),
            system: neutral(),
            tick: 1,
        },
        PublicEvent::FirstContact {
            discoverer: alpha(),
            contacted: beta(),
            system: beta_home(),
            tick: 1,
        },
        PublicEvent::TechUnlocked {
            faction: alpha(),
            tech_id: "x".to_owned(),
            tick: 1,
        },
        PublicEvent::RouteBlockaded {
            blockader: alpha(),
            victim: beta(),
            endpoint: target(),
            tick: 1,
        },
        PublicEvent::TradeCompleted {
            proposer: alpha(),
            acceptor: beta(),
            tick: 1,
        },
        PublicEvent::PlanetTerraformed {
            faction: alpha(),
            system: target(),
            tick: 1,
        },
        PublicEvent::VictoryImminent {
            leader: alpha(),
            tick: 1,
        },
    ];
    let mut seen = std::collections::BTreeSet::new();
    for e in &events {
        seen.insert(e.event_type());
        let json = serde_json::to_string(e).expect("serialise");
        let back: PublicEvent = serde_json::from_str(&json).expect("deserialise");
        assert_eq!(&back, e, "{json}");
    }
    assert_eq!(seen.len(), PublicEvent::TYPES.len(), "every kind covered");
    assert!(
        serde_json::from_str::<PublicEvent>(r#"{"type":"Nope","parties":[],"tick":1}"#).is_err()
    );
}
