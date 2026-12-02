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
    GameState, GameStatus, Planet, PlanetId, ResourceBundle, Ship, SystemId, Treaty, TreatyId,
    TreatyStatus, TreatyType,
};
use stellar_engine::validation::validator::validate;
use stellar_orchestrator::sovereign::{
    AggressiveScriptedSovereign, Phase, PlanMemory, ScriptedSovereign, Sovereign,
};
use stellar_orchestrator::view::{SystemAdjacency, WorldView, WorldViewBuilder};

use common::fixtures::*;

fn profile() -> BalanceProfile {
    BalanceProfile::small_default()
}

fn is_valid(state: &GameState, actor: &FactionId, action: &Action) -> bool {
    validate(state, actor, action, &profile(), &LaneNetwork::empty()).is_valid()
}

fn decide(state: &GameState) -> AgentResponse {
    ScriptedSovereign::new(alpha()).decide(&project(state, &alpha()))
}

fn single(response: &AgentResponse) -> &Action {
    assert_eq!(response.actions.len(), 1, "{:?}", response.actions);
    &response.actions[0]
}

fn assert_deterministic(state: &GameState) {
    let view = project(state, &alpha());
    let mut bot = ScriptedSovereign::new(alpha());
    let first = bot.decide(&view);
    let second = bot.decide(&view);
    let fresh = ScriptedSovereign::new(alpha()).decide(&view);
    assert_eq!(first, second, "same view, same bot");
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
    assert!(response.messages.is_empty(), "the scripted bot is silent");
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
    let mut bot = ScriptedSovereign::new(alpha());
    let response = bot.decide(&project(&idle_state(), &alpha()));
    assert_eq!(single(&response), &Action::hold());
    assert_eq!(bot.plan().colonise_target, None);
}

#[test]
fn plan_driven_decisions_are_deterministic_across_runs_and_fresh_instances() {
    assert_deterministic(&two_colonisable_neutrals_state());
}

// --------------------------------------------------------- memory snapshot

#[test]
fn plan_memory_snapshots_to_json_and_restores_into_a_fresh_bot() {
    let view = project(&two_colonisable_neutrals_state(), &alpha());
    let mut bot = ScriptedSovereign::new(alpha());
    assert_eq!(
        bot.snapshot(),
        json!({"coloniseTarget": null, "phase": "FORTIFY"})
    );
    bot.decide(&view);
    let snapshot = bot.snapshot();
    assert_eq!(
        snapshot,
        json!({"coloniseTarget": "sysN", "phase": "COLONISE"})
    );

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

    // The stateless bot's snapshot is null, and it accepts nothing else.
    let mut aggressive = AggressiveScriptedSovereign::new(alpha());
    assert!(aggressive.snapshot().is_null());
    assert!(aggressive.restore(&serde_json::Value::Null).is_ok());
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
fn escalation_ladder_declares_war_and_attacks_a_revealed_rival() {
    let response = aggressive(&war_scenario());
    assert!(response.messages.is_empty(), "silent in negotiation");
    assert_eq!(
        declare_war(&response),
        Some(&Action::DeclareWar { target: enemy() })
    );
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
fn declare_war_validates_and_attack_is_gated_until_war_exists() {
    let state = war_scenario();
    for action in &aggressive(&state).actions {
        let expected = !matches!(action, Action::Attack { .. });
        assert_eq!(is_valid(&state, &alpha(), action), expected, "{action:?}");
    }
}

#[test]
fn attack_validates_once_the_war_state_exists() {
    let state = war_scenario().with_war(alpha(), enemy(), 0).unwrap();
    let response = aggressive(&state);
    let attack = attack(&response).expect("still assaults while the enemy holds the system");
    assert!(is_valid(&state, &alpha(), attack));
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
fn validity_of_each_ladder_action_depends_only_on_the_war_state() {
    for state in [
        war_scenario(),
        war_scenario().with_war(alpha(), enemy(), 0).unwrap(),
    ] {
        let at_war = !state.wars.is_empty();
        for action in &aggressive(&state).actions {
            let expected = !matches!(action, Action::Attack { .. }) || at_war;
            assert_eq!(
                is_valid(&state, &alpha(), action),
                expected,
                "{action:?} at_war={at_war}"
            );
        }
    }
}

#[test]
fn the_aggressive_bot_is_deterministic() {
    let state = war_scenario();
    assert_eq!(aggressive(&state), aggressive(&state));
}

#[test]
fn holds_when_there_is_no_rival_and_nothing_to_build() {
    let state = at_tick_zero(state(
        vec![faction(alpha(), poor())],
        vec![owned_system(
            alpha_home(),
            alpha(),
            vec![full_planet(alpha_planet())],
        )],
        vec![],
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
    let state = at_tick_zero(state(
        vec![faction(alpha(), war_chest())],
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
