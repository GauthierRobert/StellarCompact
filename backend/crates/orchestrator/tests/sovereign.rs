//! The deterministic bots: ports of the Java `ScriptedSovereignTest`,
//! `AggressiveScriptedSovereignTest` and `ScriptedMatchTest`, plus memory
//! snapshot/restore.

mod common;

use std::collections::BTreeMap;

use serde_json::json;

use stellar_engine::action::{Action, AgentResponse, AttackTarget};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{
    Biome, Building, BuildingStatus, BuildingType, FactionId, Fleet, FleetId, FleetStance,
    GameState, GameStatus, Planet, PlanetId, ResourceBundle, Ship, SystemId, TechId, TechProgress,
    TechStatus, Treaty, TreatyId, TreatyStatus, TreatyType,
};
use stellar_engine::validation::validator::validate;
use stellar_orchestrator::sovereign::{
    AggressiveScriptedSovereign, Phase, PlanMemory, ScriptedSovereign, Sovereign,
};
use stellar_orchestrator::view::{SystemAdjacency, WorldView, WorldViewBuilder};

use common::fixtures::*;

/// `small-default` with free colonies: these scenarios show the bot a view
/// without a price list (and are too poor to found a colony at the shipped
/// price), and assert on what it decides, not on what it can pay.
fn profile() -> BalanceProfile {
    let mut profile = BalanceProfile::small_default();
    profile.colonisation.cost = stellar_engine::state::ResourceBundle::ZERO;
    profile
}

fn is_valid(state: &GameState, actor: &FactionId, action: &Action) -> bool {
    validate(state, actor, action, &profile(), &LaneNetwork::empty()).is_valid()
}

/// A bot with an empty research queue: the development and expansion desks on
/// their own.
fn builder_bot() -> ScriptedSovereign {
    ScriptedSovereign::new(alpha())
        .with_research(0.0, Vec::new())
        .unwrap()
}

fn decide(state: &GameState) -> AgentResponse {
    builder_bot().decide(&project(state, &alpha()))
}

fn is_diplomacy(action: &Action) -> bool {
    matches!(
        action,
        Action::ProposeTreaty { .. } | Action::AcceptTreaty { .. } | Action::SendMessage { .. }
    )
}

/// The one action of the development and expansion desks (the diplomacy desk
/// speaks alongside whenever a foreign neighbour is in view).
fn single(response: &AgentResponse) -> &Action {
    let desk: Vec<&Action> = response
        .actions
        .iter()
        .filter(|a| !is_diplomacy(a))
        .collect();
    assert_eq!(desk.len(), 1, "{:?}", response.actions);
    desk[0]
}

fn assert_deterministic(state: &GameState) {
    let view = project(state, &alpha());
    let mut bot = ScriptedSovereign::new(alpha());
    let first = bot.decide(&view);
    let memory = bot.snapshot();
    let second = bot.decide(&view);
    let fresh = ScriptedSovereign::new(alpha()).decide(&view);
    assert_eq!(first, second, "same view, same bot");
    assert_eq!(
        bot.snapshot(),
        memory,
        "re-deciding leaves the memory alone"
    );
    assert_eq!(first, fresh, "same view, fresh bot");
}

// ------------------------------------------------------- ScriptedSovereign

#[test]
fn every_emitted_action_passes_the_engine_validator() {
    let state = rich_two_faction_state();
    let response = decide(&state);
    assert!(!response.actions.is_empty());
    for action in &response.actions {
        assert!(is_valid(&state, &alpha(), action), "{action:?}");
    }
}

#[test]
fn rich_state_leads_the_bot_to_build() {
    let response = decide(&rich_two_faction_state());
    assert!(matches!(
        single(&response),
        Action::Build {
            building_type: BuildingType::Shipyard,
            ..
        }
    ));
    assert!(
        response.messages.is_empty(),
        "the scripted bot speaks through actions, never negotiation messages"
    );
}

#[test]
fn same_input_produces_same_output_across_runs() {
    assert_deterministic(&rich_two_faction_state());
}

#[test]
fn emits_hold_when_there_is_nothing_useful_to_do() {
    assert_eq!(single(&decide(&idle_state())), &Action::hold());
}

#[test]
fn does_not_re_explore_an_already_revealed_neighbour_and_holds() {
    let response = decide(&poor_with_revealed_neutral_neighbour());
    assert_eq!(single(&response), &Action::hold());
}

#[test]
fn colonises_a_reachable_neutral_when_the_frontier_is_exhausted() {
    let state = idle_fleet_parked_at_colonisable_neutral();
    let response = decide(&state);
    let action = single(&response);
    assert_eq!(
        action,
        &Action::Colonize {
            planet: planet_n1(),
            via_fleet: fleet_a()
        },
        "lowest-id planet, with the parked fleet"
    );
    assert!(is_valid(&state, &alpha(), action));
}

fn assert_builds(state: &GameState, expected: BuildingType) {
    let response = decide(state);
    assert_eq!(
        single(&response),
        &Action::Build {
            planet: planet_a(),
            slot: 0,
            building_type: expected
        },
        "lowest-id planet, lowest free slot"
    );
}

#[test]
fn builds_solar_array_under_energy_pressure() {
    assert_builds(&energy_starved_build_state(), BuildingType::SolarArray);
}

#[test]
fn builds_farm_under_food_pressure() {
    assert_builds(&food_starved_build_state(), BuildingType::Farm);
}

#[test]
fn builds_mine_when_no_resource_is_under_pressure() {
    assert_builds(&comfortable_build_state(), BuildingType::Mine);
}

#[test]
fn build_type_choice_is_deterministic_across_runs_and_fresh_instances() {
    assert_deterministic(&energy_starved_build_state());
}

#[test]
fn always_returns_a_non_empty_batch_across_many_distinct_views() {
    let mut bot = ScriptedSovereign::new(alpha());
    for state in assorted_states() {
        assert!(!bot.decide(&project(&state, &alpha())).actions.is_empty());
    }
}

#[test]
fn builds_a_shipyard_when_minerals_are_high_and_it_lacks_one() {
    let state = mineral_rich_no_shipyard_state();
    assert_builds(&state, BuildingType::Shipyard);
    assert!(is_valid(&state, &alpha(), single(&decide(&state))));
}

#[test]
fn constructs_a_colony_ship_when_it_has_a_shipyard_and_a_reachable_neutral() {
    let state = mineral_rich_with_shipyard_and_neutral_state();
    let response = decide(&state);
    let action = single(&response);
    assert_eq!(
        action,
        &Action::BuildFleet {
            system: sys_a(),
            ship_spec: ScriptedSovereign::DEFAULT_COLONY_SHIP_SPEC.to_owned(),
        }
    );
    assert!(is_valid(&state, &alpha(), action));
}

#[test]
fn colonises_a_reached_neutral_before_constructing_more_ships() {
    let response = decide(&shipyard_with_fleet_parked_at_colonisable_neutral());
    assert!(matches!(single(&response), Action::Colonize { .. }));
}

#[test]
fn poor_faction_still_does_the_early_game_thing_not_the_ship_economy() {
    let response = decide(&poor_with_revealed_neutral_neighbour());
    assert_eq!(single(&response), &Action::hold());
}

#[test]
fn ship_economy_decisions_are_deterministic_across_runs_and_fresh_instances() {
    assert_deterministic(&mineral_rich_with_shipyard_and_neutral_state());
}

#[test]
fn commits_to_an_expansion_target_and_records_the_phase() {
    let mut bot = ScriptedSovereign::new(alpha());
    let response = bot.decide(&project(&two_colonisable_neutrals_state(), &alpha()));
    assert!(matches!(response.actions[0], Action::Colonize { .. }));
    assert_eq!(
        bot.plan().colonise_target,
        Some(sys_neutral()),
        "lowest-id neutral"
    );
    assert_eq!(bot.plan().phase, Phase::Colonise);
}

#[test]
fn follows_through_on_the_same_colonise_target_across_ticks() {
    let mut bot = ScriptedSovereign::new(alpha());
    let view = project(&two_colonisable_neutrals_state(), &alpha());
    for tick in 0..5 {
        let response = bot.decide(&view);
        assert!(
            matches!(single(&response), Action::Colonize { planet, .. } if *planet == planet_n1()),
            "tick {tick}"
        );
        assert_eq!(
            bot.plan().colonise_target,
            Some(sys_neutral()),
            "tick {tick}"
        );
    }
}

#[test]
fn recovers_when_its_committed_target_is_taken_by_a_rival() {
    let mut bot = ScriptedSovereign::new(alpha());
    bot.decide(&project(&two_colonisable_neutrals_state(), &alpha()));
    assert_eq!(bot.plan().colonise_target, Some(sys_neutral()));

    let after = neutral_taken_by_rival_state();
    let response = bot.decide(&project(&after, &alpha()));
    let action = single(&response);
    assert!(matches!(action, Action::Colonize { planet, .. } if *planet == planet_m1()));
    assert_eq!(bot.plan().colonise_target, Some(sys_neutral2()));
    assert!(is_valid(&after, &alpha(), action));
}

#[test]
fn clears_the_plan_when_the_frontier_offers_nothing() {
    let mut bot = builder_bot();
    let response = bot.decide(&project(&idle_state(), &alpha()));
    assert_eq!(single(&response), &Action::hold());
    assert_eq!(bot.plan().colonise_target, None);
}

#[test]
fn plan_driven_decisions_are_deterministic_across_runs_and_fresh_instances() {
    assert_deterministic(&two_colonisable_neutrals_state());
}

// ------------------------------------- expansion, research and diplomacy

/// `home` — `colony` — `far`, plus `home` — `near`; `far` and `near` are
/// neutral, the fleet sits at alpha's colony.
fn frontier_line() -> (GameState, SystemAdjacency, LaneNetwork) {
    let (colony, near, far) = (sid("sysColony"), sid("sysNear"), sid("sysFar"));
    let state = state(
        vec![faction(alpha(), rich())],
        vec![
            owned_system(sys_a(), alpha(), vec![full_planet(planet_a())]),
            owned_system(colony.clone(), alpha(), vec![full_planet(pid("planetC"))]),
            neutral_system(near.clone(), vec![empty_planet(pid("planetNear"), 2)]),
            neutral_system(far.clone(), vec![empty_planet(pid("planetFar"), 2)]),
        ],
        vec![fleet_at(fleet_a(), alpha(), colony.clone())],
    );
    let network = LaneNetwork::builder()
        .add_lane(sys_a(), colony.clone(), 1)
        .unwrap()
        .add_lane(colony, far, 3)
        .unwrap()
        .add_lane(sys_a(), near, 1)
        .unwrap()
        .build();
    let adjacency = SystemAdjacency::from_network(&network, state.systems.keys());
    (state, adjacency, network)
}

#[test]
fn sets_out_for_the_nearest_neutral_along_lanes_it_knows() {
    let (state, adjacency, network) = frontier_line();
    let view = WorldViewBuilder::build(&state, &adjacency, &alpha(), &[]).unwrap();
    let mut bot = builder_bot();
    let response = bot.decide(&view);
    // `far` is one hop from the fleet; `near` is two (through home).
    let expected = Action::MoveFleet {
        fleet: fleet_a(),
        path: vec![sid("sysFar")],
        destination: sid("sysFar"),
    };
    assert_eq!(single(&response), &expected);
    assert!(validate(&state, &alpha(), &expected, &profile(), &network).is_valid());
    assert_eq!(bot.plan().colonise_target, Some(sid("sysFar")));
    assert_eq!(bot.plan().phase, Phase::Scout);

    // A committed target further away is still preferred, and the path there
    // runs through the bot's own systems.
    let mut committed = builder_bot();
    committed.set_plan(PlanMemory {
        colonise_target: Some(sid("sysNear")),
        phase: Phase::Scout,
        ..PlanMemory::empty()
    });
    let response = committed.decide(&view);
    let through_home = Action::MoveFleet {
        fleet: fleet_a(),
        path: vec![sys_a(), sid("sysNear")],
        destination: sid("sysNear"),
    };
    assert_eq!(single(&response), &through_home);
    assert!(validate(&state, &alpha(), &through_home, &profile(), &network).is_valid());
}

#[test]
fn one_expedition_at_a_time_and_none_on_an_empty_tank() {
    let (state, adjacency, network) = frontier_line();
    // Launch the fleet: next tick it is under way and nothing else sets out.
    let launch = Action::MoveFleet {
        fleet: fleet_a(),
        path: vec![sid("sysFar")],
        destination: sid("sysFar"),
    };
    let under_way = Resolver::resolve(
        state.clone(),
        &[SubmittedAction::new(alpha(), launch, 0)],
        &profile(),
        1,
        &network,
    )
    .with_tick(6);
    let view = WorldViewBuilder::build(&under_way, &adjacency, &alpha(), &[]).unwrap();
    assert!(view.own_fleets[0].en_route);
    assert_eq!(single(&builder_bot().decide(&view)), &Action::hold());

    // Energy at the floor: the fleet stays put rather than strand itself.
    let mut dry = state;
    dry.factions.get_mut(&alpha()).unwrap().stockpiles = bundle(
        ScriptedSovereign::DEFAULT_ENERGY_FLOOR,
        0.0,
        1000.0,
        0.0,
        0.0,
    );
    let view = WorldViewBuilder::build(&dry, &adjacency, &alpha(), &[]).unwrap();
    assert_eq!(single(&builder_bot().decide(&view)), &Action::hold());
}

#[test]
fn researches_its_queue_one_tech_at_a_time() {
    let state = idle_state();
    let mut bot = ScriptedSovereign::new(alpha());
    let first = Action::Research {
        tech_id: TechId::new(ScriptedSovereign::DEFAULT_RESEARCH_QUEUE[0]),
    };
    assert_eq!(
        bot.decide(&project(&state, &alpha())).actions,
        std::slice::from_ref(&first)
    );
    assert!(is_valid(&state, &alpha(), &first));

    // In the lab: nothing more is ordered until it is done.
    let researching = Resolver::resolve(
        state,
        &[SubmittedAction::new(alpha(), first, 0)],
        &profile(),
        1,
        &LaneNetwork::empty(),
    )
    .with_tick(6);
    let view = project(&researching, &alpha());
    assert_eq!(view.self_view.tech_researching.len(), 1);
    assert_eq!(bot.decide(&view).actions, [Action::hold()]);
}

#[test]
fn a_tech_the_profile_does_not_have_is_asked_for_ever_more_rarely() {
    // The validator rejects it every time; the bot only sees that nothing
    // changed, and backs off.
    let state = idle_state();
    let mut bot = ScriptedSovereign::new(alpha())
        .with_research(0.0, [TechId::new("noSuchTech")])
        .unwrap();
    let mut asked_on = Vec::new();
    for tick in 0..70 {
        let mut now = state.clone();
        now.tick = tick;
        let response = bot.decide(&project(&now, &alpha()));
        if response.actions != [Action::hold()] {
            assert!(!is_valid(&now, &alpha(), &response.actions[0]));
            asked_on.push(tick);
        }
    }
    assert_eq!(asked_on, [0, 1, 3, 7, 15, 31, 63]);
}

#[test]
fn greets_a_new_neighbour_once_and_proposes_non_aggression() {
    let state = rich_two_faction_state();
    let mut bot = builder_bot();
    let view = project(&state, &alpha());
    let response = bot.decide(&view);
    let greeting = Action::SendMessage {
        to: beta(),
        text: ScriptedSovereign::GREETING.to_owned(),
    };
    let proposal = Action::ProposeTreaty {
        to: beta(),
        treaty_type: TreatyType::NonAggression,
        terms: BTreeMap::new(),
        duration: None,
    };
    assert!(response.actions.contains(&greeting));
    assert!(response.actions.contains(&proposal));
    assert!(is_valid(&state, &alpha(), &greeting));
    assert!(is_valid(&state, &alpha(), &proposal));
    // Asked again in the same tick (another phase): the same answer.
    assert_eq!(bot.decide(&view), response);

    // Next tick the proposal is on the table: neither is repeated.
    let submitted: Vec<SubmittedAction> = (0u32..)
        .zip(response.actions)
        .map(|(order, action)| SubmittedAction::new(alpha(), action, order))
        .collect();
    let next =
        Resolver::resolve(state, &submitted, &profile(), 1, &LaneNetwork::empty()).with_tick(6);
    let later = bot.decide(&project(&next, &alpha()));
    assert!(
        !later.actions.iter().any(is_diplomacy),
        "{:?}",
        later.actions
    );

    // Beta, a scripted bot too, accepts what is on the table instead of
    // proposing its own.
    let mut other = ScriptedSovereign::new(beta())
        .with_research(0.0, Vec::new())
        .unwrap();
    let answer = other.decide(&project(&next, &beta()));
    let accept = answer
        .actions
        .iter()
        .find(|a| matches!(a, Action::AcceptTreaty { .. }))
        .expect("accepts the pact");
    assert!(is_valid(&next, &beta(), accept));
    assert!(
        !answer
            .actions
            .iter()
            .any(|a| matches!(a, Action::ProposeTreaty { .. }))
    );
}

// --------------------------------------------------------- memory snapshot

#[test]
fn plan_memory_snapshots_to_json_and_restores_into_a_fresh_bot() {
    let view = project(&two_colonisable_neutrals_state(), &alpha());
    let mut bot = ScriptedSovereign::new(alpha());
    assert_eq!(
        bot.snapshot(),
        json!({"coloniseTarget": null, "phase": "FORTIFY", "contacted": {}, "retries": {}})
    );
    bot.decide(&view);
    let snapshot = bot.snapshot();
    assert_eq!(snapshot["coloniseTarget"], json!("sysN"));
    assert_eq!(snapshot["phase"], json!("COLONISE"));
    assert!(
        !snapshot["retries"].as_object().unwrap().is_empty(),
        "what it asked for this tick is remembered"
    );

    // A snapshot from before the bot kept those two books still restores.
    let mut old = ScriptedSovereign::new(alpha());
    old.restore(&json!({"coloniseTarget": "sysN", "phase": "COLONISE"}))
        .unwrap();
    assert_eq!(old.plan().colonise_target, Some(sys_neutral()));
    assert!(old.plan().retries.is_empty());

    let mut resumed = ScriptedSovereign::new(alpha());
    resumed.restore(&snapshot).unwrap();
    assert_eq!(resumed.plan(), bot.plan());
    // The committed target survives the restart: after the rival scenario both
    // bots recover identically.
    let after = project(&neutral_taken_by_rival_state(), &alpha());
    assert_eq!(resumed.decide(&after), bot.decide(&after));
    assert_eq!(resumed.snapshot(), bot.snapshot());
}

#[test]
fn a_whole_bot_round_trips_through_serde() {
    let mut bot = ScriptedSovereign::new(alpha())
        .with_min_minerals_to_build(75.0)
        .unwrap();
    bot.set_plan(PlanMemory {
        colonise_target: Some(sys_neutral2()),
        phase: Phase::Fortify,
        ..PlanMemory::empty()
    });
    let text = serde_json::to_string(&bot).unwrap();
    let back: ScriptedSovereign = serde_json::from_str(&text).unwrap();
    assert_eq!(back.faction_id(), &alpha());
    assert_eq!(back.plan(), bot.plan());
    assert_eq!(serde_json::to_string(&back).unwrap(), text);

    let aggressive = AggressiveScriptedSovereign::new(beta());
    let text = serde_json::to_string(&aggressive).unwrap();
    let back: AggressiveScriptedSovereign = serde_json::from_str(&text).unwrap();
    assert_eq!(back.faction_id(), &beta());
}

#[test]
fn a_malformed_snapshot_is_rejected_and_leaves_the_plan_alone() {
    let mut bot = ScriptedSovereign::new(alpha());
    bot.decide(&project(&two_colonisable_neutrals_state(), &alpha()));
    let before = bot.plan().clone();
    assert!(bot.restore(&json!({"phase": "CONQUER"})).is_err());
    assert!(bot.restore(&json!("nonsense")).is_err());
    assert_eq!(bot.plan(), &before);

    // The aggressive bot's only memory is its retry book. `null` — the snapshot
    // of the memoryless bot it used to be — restores as an empty one.
    let mut aggressive = AggressiveScriptedSovereign::new(alpha());
    assert_eq!(aggressive.snapshot(), json!({}));
    assert!(aggressive.restore(&serde_json::Value::Null).is_ok());
    assert!(aggressive.restore(&json!({})).is_ok());
    assert!(aggressive.restore(&json!({"phase": "SCOUT"})).is_err());
}

#[test]
fn bot_thresholds_must_be_sane_numbers() {
    assert!(
        ScriptedSovereign::new(alpha())
            .with_min_minerals_to_build(-1.0)
            .is_err()
    );
    assert!(
        ScriptedSovereign::new(alpha())
            .with_min_minerals_to_build(f64::NAN)
            .is_err()
    );
    assert!(
        ScriptedSovereign::new(alpha())
            .with_pressure_floors(-0.1, 1.0)
            .is_err()
    );
    assert!(
        ScriptedSovereign::new(alpha())
            .with_ship_economy(10.0, "  ")
            .is_err()
    );
    assert!(AggressiveScriptedSovereign::with_thresholds(alpha(), -1.0, 1.0).is_err());
    assert!(
        ScriptedSovereign::new(alpha())
            .with_ship_economy(10.0, "hauler")
            .is_ok()
    );
}

// --------------------------------------------- AggressiveScriptedSovereign

fn alpha_home() -> SystemId {
    sid("sysAlphaHome")
}
fn enemy_sys() -> SystemId {
    sid("sysEnemy")
}
fn alpha_fleet() -> FleetId {
    flid("fleetAlpha")
}
fn alpha_planet() -> PlanetId {
    pid("planetAlpha")
}

fn war_adjacency() -> SystemAdjacency {
    SystemAdjacency::of(BTreeMap::from([
        (alpha_home(), vec![enemy_sys()]),
        (enemy_sys(), vec![alpha_home()]),
    ]))
}

fn war_chest() -> ResourceBundle {
    bundle(5000.0, 5000.0, 5000.0, 5000.0, 100.0)
}

fn combat_fleet(id: FleetId, owner: FactionId, at: SystemId, spec: &str, count: i32) -> Fleet {
    Fleet::stationed(
        id,
        owner,
        at,
        FleetStance::Aggressive,
        vec![Ship::new(spec, count)],
    )
}

fn at_tick_zero(mut state: GameState) -> GameState {
    state.game_seed = 7;
    state.tick = 0;
    state
}

fn war_scenario() -> GameState {
    at_tick_zero(state(
        vec![faction(alpha(), war_chest()), faction(enemy(), war_chest())],
        vec![
            owned_system(alpha_home(), alpha(), vec![empty_planet(alpha_planet(), 3)]),
            owned_system(
                enemy_sys(),
                enemy(),
                vec![empty_planet(pid("planetEnemy"), 2)],
            ),
        ],
        vec![
            combat_fleet(alpha_fleet(), alpha(), alpha_home(), "corvette", 8),
            combat_fleet(flid("fleetEnemy"), enemy(), enemy_sys(), "scout", 1),
        ],
    ))
}

fn aggressive_view(state: &GameState) -> WorldView {
    WorldViewBuilder::build(state, &war_adjacency(), &alpha(), &[]).unwrap()
}

fn aggressive(state: &GameState) -> AgentResponse {
    AggressiveScriptedSovereign::new(alpha()).decide(&aggressive_view(state))
}

fn attack(response: &AgentResponse) -> Option<&Action> {
    response
        .actions
        .iter()
        .find(|a| matches!(a, Action::Attack { .. }))
}

fn declare_war(response: &AgentResponse) -> Option<&Action> {
    response
        .actions
        .iter()
        .find(|a| matches!(a, Action::DeclareWar { .. }))
}

#[test]
fn escalation_ladder_declares_war_then_attacks_a_revealed_rival() {
    // At peace: the declaration, and no attack the validator could only reject.
    let response = aggressive(&war_scenario());
    assert!(response.messages.is_empty(), "silent in negotiation");
    assert_eq!(
        declare_war(&response),
        Some(&Action::DeclareWar { target: enemy() })
    );
    assert_eq!(attack(&response), None);

    // At war: the attack, and no second declaration.
    let at_war = war_scenario().with_war(alpha(), enemy(), 0).unwrap();
    let response = aggressive(&at_war);
    assert_eq!(declare_war(&response), None);
    assert_eq!(
        attack(&response),
        Some(&Action::Attack {
            fleet: alpha_fleet(),
            target: AttackTarget::System {
                system: enemy_sys()
            },
        })
    );
}

#[test]
fn attack_validates_once_the_war_state_exists() {
    let state = war_scenario().with_war(alpha(), enemy(), 0).unwrap();
    let response = aggressive(&state);
    let attack = attack(&response).expect("still assaults while the enemy holds the system");
    assert!(is_valid(&state, &alpha(), attack));
}

/// `home` — `mid` — `enemy`: alpha owns the first two, its fleet sits at home,
/// two lanes from the enemy.
fn deep_front() -> (GameState, SystemAdjacency, LaneNetwork) {
    let mid = sid("sysAlphaMid");
    let state = at_tick_zero(state(
        vec![faction(alpha(), war_chest()), faction(enemy(), war_chest())],
        vec![
            owned_system(alpha_home(), alpha(), vec![full_planet(alpha_planet())]),
            owned_system(mid.clone(), alpha(), vec![full_planet(pid("planetMid"))]),
            owned_system(enemy_sys(), enemy(), vec![full_planet(pid("planetEnemy"))]),
        ],
        vec![combat_fleet(
            alpha_fleet(),
            alpha(),
            alpha_home(),
            "corvette",
            8,
        )],
    ))
    .with_war(alpha(), enemy(), 0)
    .unwrap();
    let network = LaneNetwork::builder()
        .add_lane(alpha_home(), mid.clone(), 1)
        .unwrap()
        .add_lane(mid, enemy_sys(), 1)
        .unwrap()
        .build();
    let adjacency = SystemAdjacency::from_network(&network, state.systems.keys());
    (state, adjacency, network)
}

#[test]
fn a_fleet_out_of_range_advances_to_the_front_before_it_attacks() {
    let (state, adjacency, network) = deep_front();
    let mid = sid("sysAlphaMid");
    let mut bot = AggressiveScriptedSovereign::new(alpha());
    let view = WorldViewBuilder::build(&state, &adjacency, &alpha(), &[]).unwrap();
    let response = bot.decide(&view);
    assert_eq!(attack(&response), None, "two lanes away: out of range");
    let advance = response
        .actions
        .iter()
        .find(|a| matches!(a, Action::MoveFleet { .. }))
        .expect("moves into range");
    assert_eq!(
        advance,
        &Action::MoveFleet {
            fleet: alpha_fleet(),
            path: vec![mid.clone()],
            destination: mid.clone(),
        }
    );
    for action in &response.actions {
        assert!(
            validate(&state, &alpha(), action, &profile(), &network).is_valid(),
            "{action:?}"
        );
    }

    // Parked at the front, it strikes, and the strike is in range.
    let mut arrived = state;
    arrived.fleets.get_mut(&alpha_fleet()).unwrap().location = Some(mid);
    arrived.tick = 2;
    let view = WorldViewBuilder::build(&arrived, &adjacency, &alpha(), &[]).unwrap();
    let response = bot.decide(&view);
    let strike = attack(&response).expect("in range now");
    assert!(validate(&arrived, &alpha(), strike, &profile(), &network).is_valid());
}

#[test]
fn an_active_non_aggression_treaty_suppresses_war_and_attack() {
    let state = war_scenario().with_treaty(Treaty {
        id: TreatyId::new("treatyNap"),
        treaty_type: TreatyType::NonAggression,
        parties: vec![alpha(), enemy()],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: 1000,
        status: TreatyStatus::Active,
    });
    let response = aggressive(&state);
    assert_eq!(declare_war(&response), None);
    assert_eq!(attack(&response), None);
}

#[test]
fn every_ladder_action_is_valid_in_peace_and_in_war() {
    for state in [
        war_scenario(),
        war_scenario().with_war(alpha(), enemy(), 0).unwrap(),
    ] {
        let at_war = !state.wars.is_empty();
        let response = aggressive(&state);
        assert!(response.actions.len() >= 2, "{:?}", response.actions);
        for action in &response.actions {
            assert!(
                is_valid(&state, &alpha(), action),
                "{action:?} at_war={at_war}"
            );
        }
    }
}

#[test]
fn the_aggressive_bot_is_deterministic() {
    let state = war_scenario();
    assert_eq!(aggressive(&state), aggressive(&state));
    let mut bot = AggressiveScriptedSovereign::new(alpha());
    let view = aggressive_view(&state);
    let first = bot.decide(&view);
    let memory = bot.snapshot();
    assert_eq!(bot.decide(&view), first, "asked again on the same tick");
    assert_eq!(bot.snapshot(), memory);
}

fn with_doctrine(mut faction: stellar_engine::state::Faction) -> stellar_engine::state::Faction {
    let doctrine = TechId::new(AggressiveScriptedSovereign::WARSHIP_TECH);
    faction.tech_progress.insert(
        doctrine.clone(),
        TechProgress {
            tech_id: doctrine,
            status: TechStatus::Unlocked,
            progress: 0,
        },
    );
    faction
}

#[test]
fn researches_the_warship_doctrine_once() {
    let state = war_scenario();
    let response = aggressive(&state);
    let research = Action::Research {
        tech_id: TechId::new(AggressiveScriptedSovereign::WARSHIP_TECH),
    };
    assert!(response.actions.contains(&research));
    assert!(is_valid(&state, &alpha(), &research));

    // Next tick it is in the lab: not ordered again.
    let next = Resolver::resolve(
        state,
        &[SubmittedAction::new(alpha(), research.clone(), 0)],
        &profile(),
        7,
        &LaneNetwork::empty(),
    )
    .with_tick(1);
    assert!(!aggressive(&next).actions.contains(&research));
}

#[test]
fn holds_when_there_is_no_rival_and_nothing_to_build() {
    let state = at_tick_zero(state(
        vec![with_doctrine(faction(alpha(), poor()))],
        vec![owned_system(
            alpha_home(),
            alpha(),
            vec![full_planet(alpha_planet())],
        )],
        vec![fleet_at(alpha_fleet(), alpha(), alpha_home())],
    ));
    let view = WorldViewBuilder::build(&state, &SystemAdjacency::none(), &alpha(), &[]).unwrap();
    let response = AggressiveScriptedSovereign::new(alpha()).decide(&view);
    assert_eq!(single(&response), &Action::hold());
}

#[test]
fn a_rich_bot_with_a_shipyard_builds_a_warship() {
    let with_yard = Planet::new(
        alpha_planet(),
        Biome::Terran,
        2,
        100,
        vec![Building::new(
            0,
            BuildingType::Shipyard,
            BuildingStatus::Active,
            0,
        )],
    );
    // The doctrine known, a Shipyard, and no fleet left.
    let state = at_tick_zero(state(
        vec![with_doctrine(faction(alpha(), war_chest()))],
        vec![owned_system(alpha_home(), alpha(), vec![with_yard])],
        vec![],
    ));
    let view = WorldViewBuilder::build(&state, &SystemAdjacency::none(), &alpha(), &[]).unwrap();
    let response = AggressiveScriptedSovereign::new(alpha()).decide(&view);
    assert!(response.actions.iter().any(|a| matches!(
        a,
        Action::BuildFleet { ship_spec, .. } if ship_spec == AggressiveScriptedSovereign::WARSHIP_SPEC
    )));
}

// ------------------------------------------------------- ScriptedMatchTest

const TICKS: i64 = 8;

/// The hand-rolled loop of the Java test: no lanes, seed `gameSeed ^ tick`.
fn run_hand_rolled_match() -> GameState {
    let profile = profile();
    let network = LaneNetwork::empty();
    let mut state = rich_two_faction_state();
    let mut bots = [
        ScriptedSovereign::new(alpha()),
        ScriptedSovereign::new(beta()),
    ];
    for _ in 0..TICKS {
        let mut submitted = Vec::new();
        for bot in &mut bots {
            let actor = bot.faction_id().clone();
            let view =
                WorldViewBuilder::build_without_inbox(&state, &SystemAdjacency::none(), &actor)
                    .unwrap();
            for (order, action) in (0u32..).zip(bot.decide(&view).actions) {
                assert!(
                    validate(&state, &actor, &action, &profile, &network).is_valid(),
                    "tick {}: {actor} emitted an invalid {action:?}",
                    state.tick
                );
                submitted.push(SubmittedAction::new(actor.clone(), action, order));
            }
        }
        let seed = state.game_seed ^ state.tick;
        let tick = state.tick;
        state = Resolver::resolve(state, &submitted, &profile, seed, &network).with_tick(tick + 1);
    }
    state
}

#[test]
fn scripted_bots_play_a_full_headless_match_with_only_valid_actions() {
    let end = run_hand_rolled_match();
    assert_eq!(end.tick, 5 + TICKS);
    assert_eq!(end.status, GameStatus::Running);
}

#[test]
fn the_match_is_deterministic_per_seed() {
    assert_eq!(run_hand_rolled_match(), run_hand_rolled_match());
}

// ------------------------------------------------- victory awareness (bots)

use stellar_engine::state::{
    PhysicalResource, Route, RouteId, RouteKind, RouteStatus, TradeOffer, VictoryHold, marks,
};

/// The view the runner gives a bot: with the price list of `small-default`.
fn priced_view(state: &GameState, me: &FactionId) -> WorldView {
    WorldViewBuilder::build_with_profile(
        state,
        &war_adjacency(),
        me,
        &[],
        &BalanceProfile::small_default(),
    )
    .unwrap()
}

fn pact(id: &str, kind: TreatyType, a: FactionId, b: FactionId) -> Treaty {
    Treaty {
        id: TreatyId::new(id),
        treaty_type: kind,
        parties: vec![a, b],
        terms: BTreeMap::new(),
        status: TreatyStatus::Active,
        signed_tick: 0,
        expires_tick: 10_000,
    }
}

fn with_hold(mut state: GameState, kind: &str, holder: FactionId) -> GameState {
    state.victory_holds.insert(
        kind.to_owned(),
        VictoryHold {
            holders: vec![holder],
            since_tick: 0,
        },
    );
    state
}

fn breaks(response: &AgentResponse) -> Vec<&TreatyId> {
    response
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::BreakTreaty { treaty_id } => Some(treaty_id),
            _ => None,
        })
        .collect()
}

#[test]
fn the_view_names_both_ways_to_win_and_the_rule_of_each_hold() {
    let state = with_hold(
        with_hold(war_scenario(), VictoryHold::INFLUENCE_TOP, enemy()),
        VictoryHold::ALTERNATE,
        enemy(),
    );
    let view = priced_view(&state, &alpha());
    let rules = view.rules.as_ref().unwrap();
    assert_eq!(rules.victory_condition, "DOMINATION");
    assert_eq!(rules.victory_hold_ticks, 65);
    assert_eq!(rules.victory_thresholds["systemPct"], 0.63);
    let alternate = rules.victory_alternate.as_ref().expect("an alternate");
    assert_eq!(alternate.condition, "ECONOMIC");
    assert_eq!(alternate.hold_ticks, 0);
    assert_eq!(alternate.thresholds["influenceTarget"], 1000.0);
    assert_eq!(alternate.thresholds["orTopForTicks"], 100.0);
    assert_eq!(alternate.thresholds["orTopMinShare"], 0.36);
    // Each hold is judged by its own rule, not the primary condition's.
    let hold = |kind: &str| view.victory_holds.iter().find(|h| h.kind == kind).unwrap();
    assert_eq!(
        hold(VictoryHold::INFLUENCE_TOP).condition.as_deref(),
        Some("ECONOMIC")
    );
    assert_eq!(hold(VictoryHold::INFLUENCE_TOP).required_ticks, Some(100));
    assert_eq!(hold(VictoryHold::ALTERNATE).required_ticks, Some(0));
    // The wire names.
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["rules"]["victoryAlternate"]["condition"], "ECONOMIC");
    assert_eq!(json["rules"]["hardTickLimit"], 400);
    assert_eq!(json["victoryHolds"][1]["requiredTicks"], 100);
    // A profile without an alternate says nothing about one.
    let mut single = BalanceProfile::small_default();
    single.victory.alternate = None;
    let view =
        WorldViewBuilder::build_with_profile(&state, &war_adjacency(), &alpha(), &[], &single)
            .unwrap();
    let json = serde_json::to_value(&view).unwrap();
    assert!(json["rules"].get("victoryAlternate").is_none());
    assert!(
        view.victory_holds
            .iter()
            .find(|h| h.kind == VictoryHold::ALTERNATE)
            .unwrap()
            .required_ticks
            .is_none()
    );
}

#[test]
fn the_aggressor_turns_on_a_faction_that_is_on_course_to_win() {
    // Three corvettes: armed, but not strong enough to break a pact for sport.
    let mut base = war_scenario();
    base.fleets.insert(
        alpha_fleet(),
        combat_fleet(alpha_fleet(), alpha(), alpha_home(), "corvette", 3),
    );
    let base = base.with_treaty(pact("nap", TreatyType::NonAggression, alpha(), enemy()));
    let quiet = AggressiveScriptedSovereign::new(alpha()).decide(&priced_view(&base, &alpha()));
    assert!(breaks(&quiet).is_empty(), "{:?}", quiet.actions);
    assert!(declare_war(&quiet).is_none());

    // The neighbour takes the Influence lead: the pact goes, and it is
    // sabotaged on the cadence tick.
    let led = with_hold(base.clone(), VictoryHold::INFLUENCE_TOP, enemy());
    let response = AggressiveScriptedSovereign::new(alpha()).decide(&priced_view(&led, &alpha()));
    assert_eq!(breaks(&response), vec![&TreatyId::new("nap")]);
    assert!(response.actions.contains(&Action::Espionage {
        target: enemy(),
        operation_type: stellar_engine::action::EspionageOperation::Sabotage,
    }));
    for action in &response.actions {
        let verdict = validate(
            &led,
            &alpha(),
            action,
            &BalanceProfile::small_default(),
            &LaneNetwork::empty(),
        );
        assert!(verdict.is_valid(), "{action:?}: {verdict:?}");
    }
    // With the pact gone it declares war on the leader.
    let mut open = led.clone();
    open.treaties.clear();
    let response = AggressiveScriptedSovereign::new(alpha()).decide(&priced_view(&open, &alpha()));
    assert_eq!(
        declare_war(&response),
        Some(&Action::DeclareWar { target: enemy() })
    );
    // Its own lead is no threat to itself.
    let mine = with_hold(base, VictoryHold::INFLUENCE_TOP, alpha());
    let response = AggressiveScriptedSovereign::new(alpha()).decide(&priced_view(&mine, &alpha()));
    assert!(breaks(&response).is_empty());
}

#[test]
fn a_route_under_escort_is_not_raided() {
    let route = RouteId::new("route-enemy");
    let mut state = war_scenario()
        .with_war(alpha(), enemy(), 0)
        .unwrap()
        .with_route(Route {
            id: route.clone(),
            owner: enemy(),
            system_a: enemy_sys(),
            system_b: enemy_sys(),
            kind: RouteKind::Commercial,
            resources: vec![PhysicalResource::Food],
            volume: 4.0,
            status: RouteStatus::Blockaded,
        });
    state.tick = 20;
    let raid = Action::Raid {
        fleet: alpha_fleet(),
        route_id: route.clone(),
    };
    let decide = |state: &GameState| {
        AggressiveScriptedSovereign::new(alpha()).decide(&priced_view(state, &alpha()))
    };
    // Never raided: the raid is ordered, on any tick.
    let view = priced_view(&state, &alpha());
    assert!(!view.sighted_routes[0].escorted);
    assert!(decide(&state).actions.contains(&raid));
    // Raided three ticks ago (cooldown 12): the view says so, no raid.
    state.marks.insert(marks::raid(&route), 17);
    let view = priced_view(&state, &alpha());
    assert!(view.sighted_routes[0].escorted);
    assert!(!decide(&state).actions.contains(&raid));
    // The escort is gone on the tick the engine would let a raid land again.
    state.tick = 29;
    assert!(!priced_view(&state, &alpha()).sighted_routes[0].escorted);
    assert!(decide(&state).actions.contains(&raid));
    // Without a profile the flag is never set (and never on the wire).
    state.tick = 20;
    let plain = aggressive_view(&state);
    assert!(!plain.sighted_routes[0].escorted);
    assert!(!serde_json::to_string(&plain).unwrap().contains("escorted"));
}

fn with_tech(
    mut faction: stellar_engine::state::Faction,
    tech: &str,
) -> stellar_engine::state::Faction {
    let id = TechId::new(tech);
    faction.tech_progress.insert(
        id.clone(),
        TechProgress {
            tech_id: id,
            status: TechStatus::Unlocked,
            progress: 0,
        },
    );
    faction
}

fn builds(response: &AgentResponse) -> Vec<BuildingType> {
    response
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::Build { building_type, .. } => Some(*building_type),
            _ => None,
        })
        .collect()
}

#[test]
fn the_peaceful_bot_contests_an_influence_lead_and_embargoes_the_leader() {
    let mut state = war_scenario();
    state.tick = 6; // a trade-cadence tick
    let alpha_faction = with_tech(
        with_tech(state.factions[&alpha()].clone(), "marketNetworks"),
        ScriptedSovereign::PRESTIGE_TECH,
    );
    state.factions.insert(alpha(), alpha_faction);
    let offer = stellar_engine::state::MarketOrderId::new("offer-1");
    state.trade_offers.insert(
        offer.clone(),
        TradeOffer {
            id: offer.clone(),
            from: enemy(),
            to: alpha(),
            give: bundle(40.0, 0.0, 0.0, 0.0, 0.0),
            receive: bundle(0.0, 30.0, 0.0, 0.0, 0.0),
            placed_tick: 5,
            expires_tick: 60,
        },
    );
    let state = state.with_treaty(pact("nap", TreatyType::NonAggression, alpha(), enemy()));
    let accept = Action::AcceptTrade {
        offer_id: offer.clone(),
    };
    let decline = Action::DeclineTrade { offer_id: offer };

    // Nobody leads: a fair offer is taken, and no Monument for one system.
    let response = ScriptedSovereign::new(alpha()).decide(&priced_view(&state, &alpha()));
    assert!(response.actions.contains(&accept), "{:?}", response.actions);
    assert!(!builds(&response).contains(&BuildingType::Monument));

    // The neighbour leads on Influence: no trade with it, and a Monument.
    let led = with_hold(state.clone(), VictoryHold::INFLUENCE_TOP, enemy());
    let response = ScriptedSovereign::new(alpha()).decide(&priced_view(&led, &alpha()));
    assert!(
        response.actions.contains(&decline),
        "{:?}",
        response.actions
    );
    assert_eq!(builds(&response), vec![BuildingType::Monument]);
    assert!(!response.actions.iter().any(|a| matches!(
        a,
        Action::ProposeTreaty {
            treaty_type: TreatyType::TradePact,
            ..
        }
    )));

    // Leading itself, it fortifies instead.
    let mine = with_hold(state, VictoryHold::INFLUENCE_TOP, alpha());
    let response = ScriptedSovereign::new(alpha()).decide(&priced_view(&mine, &alpha()));
    assert_eq!(builds(&response), vec![BuildingType::DefensePlatform]);
    for action in &response.actions {
        let verdict = validate(
            &mine,
            &alpha(),
            action,
            &BalanceProfile::small_default(),
            &LaneNetwork::empty(),
        );
        assert!(verdict.is_valid(), "{action:?}: {verdict:?}");
    }
}

// ------------------------------------------- found on the server's real maps

/// The builder parked at a world it cannot pay for yet saves for the colony
/// instead of spending the same Minerals on a Mine every time it has 50 of
/// them: on the server's map (a scout, the profile's starter stockpile and a
/// 60-Mineral colony) that kept some factions on one system for a whole match.
#[test]
fn a_bot_parked_at_a_world_it_cannot_pay_for_yet_saves_for_the_colony() {
    let shipped = BalanceProfile::small_default();
    let cost = shipped.colonisation.cost;
    let view_of = |minerals: f64| {
        let mut state = idle_fleet_parked_at_colonisable_neutral();
        let faction = state.factions.get_mut(&alpha()).unwrap();
        faction.stockpiles = ResourceBundle::new(200.0, minerals, 200.0, 0.0, 0.0);
        WorldViewBuilder::build_with_profile(
            &state,
            &fully_connected(&state),
            &alpha(),
            &[],
            &shipped,
        )
        .unwrap()
    };
    let colonises = |response: &AgentResponse| {
        response
            .actions
            .iter()
            .any(|a| matches!(a, Action::Colonize { .. }))
    };

    // Enough for a Mine (the build floor is 50), not for the colony.
    let short = cost.minerals - 5.0;
    assert!(short >= ScriptedSovereign::DEFAULT_MIN_MINERALS_TO_BUILD);
    for mut bot in [
        Box::new(builder_bot()) as Box<dyn Sovereign>,
        Box::new(AggressiveScriptedSovereign::new(alpha())),
    ] {
        let waiting = bot.decide(&view_of(short));
        assert!(!colonises(&waiting), "{:?}", waiting.actions);
        assert!(
            builds(&waiting).is_empty(),
            "the colony's Minerals are not spent on {:?}",
            waiting.actions
        );
        // Covered: the colony is founded.
        let paid = bot.decide(&view_of(cost.minerals));
        assert!(colonises(&paid), "{:?}", paid.actions);
    }
}

/// A pact signed with an enemy while the war still runs binds the raider:
/// the aggressor leaves that enemy's routes alone (the validator would refuse
/// the strike with `TREATY_FORBIDS`, tick after tick).
#[test]
fn a_route_of_an_enemy_under_a_pact_is_neither_blockaded_nor_raided() {
    for status in [RouteStatus::Active, RouteStatus::Blockaded] {
        let state = war_scenario()
            .with_war(alpha(), enemy(), 0)
            .unwrap()
            .with_route(Route {
                id: RouteId::new("route-enemy"),
                owner: enemy(),
                system_a: enemy_sys(),
                system_b: enemy_sys(),
                kind: RouteKind::Commercial,
                resources: vec![PhysicalResource::Food],
                volume: 4.0,
                status,
            });
        let strikes = |state: &GameState| {
            let view = priced_view(state, &alpha());
            assert_eq!(view.sighted_routes.len(), 1);
            AggressiveScriptedSovereign::new(alpha())
                .decide(&view)
                .actions
                .into_iter()
                .filter(|a| matches!(a, Action::Raid { .. } | Action::Blockade { .. }))
                .count()
        };
        assert_eq!(strikes(&state), 1, "{status:?}: at war, no pact");
        let bound = state.with_treaty(pact(
            "pact-in-wartime",
            TreatyType::NonAggression,
            alpha(),
            enemy(),
        ));
        assert_eq!(strikes(&bound), 0, "{status:?}: bound by the pact");
    }
}
