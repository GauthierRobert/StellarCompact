//! The LLM seat, driven by a scripted chat model: view → prompt → validation
//! loop → decision, under the phase deadline.

mod common;

use std::sync::Arc;
use std::time::Duration;

use tokio::time::Instant;

use stellar_agent::chat::{ChatModelRegistry, ModelTier};
use stellar_agent::parse::AgentResponseParser;
use stellar_agent::prompt::{PromptAssembler, PromptBudget, SovereignConfig};
use stellar_agent::testkit::{ScriptedChatModel, ScriptedTurn};
use stellar_agent::validate::ActionValidationLoop;
use stellar_engine::action::{Action, AgentResponse, Message};
use stellar_engine::config::BalanceProfile;
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{BuildingType, FactionId, GameState};
use stellar_orchestrator::sovereign::{ScriptedSovereign, Sovereign};
use stellar_orchestrator::tick::{
    LlmSeat, SeatHandle, TickContext, TickOrchestrator, TickProperties, TickResult,
};
use stellar_orchestrator::view::{SystemAdjacency, WorldView};

use common::fixtures::*;

const ACTION_TIMEOUT: Duration = Duration::from_secs(2);

fn state() -> GameState {
    common::fixtures::state(
        vec![faction(alpha(), rich()), faction(beta(), rich())],
        vec![
            owned_system(sys_a(), alpha(), vec![empty_planet(planet_a(), 3)]),
            owned_system(sys_b(), beta(), vec![empty_planet(planet_b(), 3)]),
        ],
        vec![],
    )
}

fn ctx(state: GameState) -> TickContext {
    TickContext::new(
        state,
        BalanceProfile::small_default(),
        LaneNetwork::empty(),
        SystemAdjacency::none(),
    )
}

fn orchestrator(rounds: u32) -> TickOrchestrator {
    TickOrchestrator::new(TickProperties::new(
        Duration::from_secs(5),
        Duration::from_secs(1),
        ACTION_TIMEOUT,
        rounds,
    ))
}

fn config() -> SovereignConfig {
    SovereignConfig::new(
        "a patient merchant prince of the Outer Rim",
        ["corner the deuterium market", "never fire the first shot"],
        ["do not break a signed treaty"],
    )
}

/// BETA played by `model`.
fn llm_seat(model: &Arc<ScriptedChatModel>) -> LlmSeat {
    let models = ChatModelRegistry::uniform("scripted", Arc::clone(model) as _, 4);
    LlmSeat::new(
        beta(),
        config(),
        None,
        Arc::new(models),
        Arc::new(PromptAssembler::new(PromptBudget::default())),
        Arc::new(ActionValidationLoop::new(AgentResponseParser::default())),
    )
}

fn seats(model: &Arc<ScriptedChatModel>) -> [SeatHandle; 2] {
    [
        SeatHandle::scripted(ScriptedSovereign::new(alpha())),
        SeatHandle::new(llm_seat(model)),
    ]
}

fn reply(messages: Vec<Message>, actions: Vec<Action>) -> String {
    serde_json::to_string(&AgentResponse::now(messages, actions)).unwrap()
}

fn build_mine() -> Action {
    Action::Build {
        planet: planet_b(),
        slot: 0,
        building_type: BuildingType::Mine,
    }
}

/// Building on ALPHA's planet: well-formed, but the engine rejects it for BETA.
fn build_on_foreign_planet() -> Action {
    Action::Build {
        planet: planet_a(),
        slot: 0,
        building_type: BuildingType::Mine,
    }
}

fn actions_of<'a>(result: &'a TickResult, who: &FactionId) -> Vec<&'a Action> {
    result
        .submitted
        .iter()
        .filter(|s| s.actor == *who)
        .map(|s| &s.action)
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_valid_answer_becomes_the_seats_validated_actions() {
    let model = Arc::new(ScriptedChatModel::new([reply(vec![], vec![build_mine()])]));
    let result = orchestrator(0)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();

    assert_eq!(model.call_count(), 1);
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
    assert!(
        !actions_of(&result, &alpha()).is_empty(),
        "the scripted seat played alongside"
    );
    assert!(result.holds.is_empty());
    let built = &result.resolved_state.systems[&sys_b()].planets[0].buildings;
    assert_eq!(built.len(), 1, "the engine resolved the model's build");
}

/// The Java `anLlmSeatRunsThroughTheAgentRuntimeLoopUnderTheSameDeadline`.
#[tokio::test(start_paused = true)]
async fn a_model_that_answers_hold_submits_only_that_hold() {
    let model = Arc::new(ScriptedChatModel::new([r#"{"actions":[{"type":"Hold"}]}"#]));
    let result = orchestrator(0)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();
    assert_eq!(actions_of(&result, &beta()), [&Action::hold()]);
    assert!(
        actions_of(&result, &alpha())
            .iter()
            .any(|a| **a != Action::hold())
    );
}

#[tokio::test(start_paused = true)]
async fn an_invalid_answer_gets_exactly_one_re_prompt() {
    let model = Arc::new(ScriptedChatModel::new([
        reply(vec![], vec![build_on_foreign_planet()]),
        reply(vec![], vec![build_mine()]),
    ]));
    let result = orchestrator(0)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();

    assert_eq!(model.call_count(), 2, "one call, one corrective re-prompt");
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
    let (first, second) = (model.prompt_text(0), model.prompt_text(1));
    assert!(
        second.len() > first.len(),
        "the re-prompt carries the rejection notice"
    );
    assert!(second.starts_with(&first[..first.len().min(200)]));
}

#[tokio::test(start_paused = true)]
async fn an_answer_that_stays_invalid_holds_and_nothing_invalid_is_submitted() {
    let model = Arc::new(ScriptedChatModel::new([
        "I think I shall build a Death Star.".to_owned(),
        reply(vec![], vec![build_on_foreign_planet()]),
        reply(vec![], vec![build_mine()]),
    ]));
    let result = orchestrator(0)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();

    assert_eq!(model.call_count(), 2, "never a third call");
    assert!(actions_of(&result, &beta()).is_empty());
    assert!(
        result.resolved_state.systems[&sys_a()].planets[0]
            .buildings
            .len()
            <= 1
    );
    assert!(
        result.resolved_state.systems[&sys_b()].planets[0]
            .buildings
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn a_model_that_never_answers_holds_at_the_phase_deadline() {
    let model = Arc::new(ScriptedChatModel::with_turns([
        ScriptedTurn::Hang,
        ScriptedTurn::Reply(reply(vec![], vec![build_mine()])),
    ]));
    let seats = seats(&model);
    let started = Instant::now();
    let first = orchestrator(0)
        .run_tick(&seats, ctx(state()))
        .await
        .unwrap();

    assert_eq!(
        started.elapsed(),
        ACTION_TIMEOUT,
        "the tick ends at the deadline"
    );
    assert!(actions_of(&first, &beta()).is_empty());
    assert!(
        !actions_of(&first, &alpha()).is_empty(),
        "the galaxy did not wait"
    );

    // The seat is intact: next tick it answers and acts.
    let next = first.resolved_state.with_tick(first.tick + 1);
    let second = orchestrator(0).run_tick(&seats, ctx(next)).await.unwrap();
    assert_eq!(actions_of(&second, &beta()), [&build_mine()]);
    assert_eq!(model.call_count(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_slow_answer_inside_the_deadline_is_used() {
    let model = Arc::new(ScriptedChatModel::with_turns([ScriptedTurn::DelayedReply(
        Duration::from_millis(1500),
        reply(vec![], vec![build_mine()]),
    )]));
    let started = Instant::now();
    let result = orchestrator(0)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();
    assert_eq!(started.elapsed(), Duration::from_millis(1500));
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
}

#[tokio::test(start_paused = true)]
async fn the_prompt_carries_persona_goals_constraints_and_only_the_seats_own_view() {
    let model = Arc::new(ScriptedChatModel::new([r#"{"actions":[]}"#]));
    let mut state = state();
    // A secret of ALPHA's that must never reach BETA's model.
    let rival = state.factions.remove(&alpha()).unwrap();
    state.put_faction(rival.with_stockpiles(bundle(31337.0, 31338.0, 31339.0, 31340.0, 31341.0)));
    orchestrator(0)
        .run_tick(&seats(&model), ctx(state))
        .await
        .unwrap();

    let request = &model.requests()[0];
    for owner_text in [
        "a patient merchant prince of the Outer Rim",
        "corner the deuterium market",
        "never fire the first shot",
        "do not break a signed treaty",
    ] {
        assert!(
            request.system.contains(owner_text),
            "system prompt lacks `{owner_text}`"
        );
    }
    let prompt = model.prompt_text(0);
    assert!(prompt.contains(r#""id":"beta""#), "the view is BETA's own");
    assert!(prompt.contains("planetB"));
    for secret in ["3133", "planetA", "sysA"] {
        assert!(
            !prompt.contains(secret),
            "`{secret}` leaked into the prompt"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn negotiation_yields_messages_only_and_the_action_phase_actions_only() {
    let answer = reply(vec![Message::new(alpha(), "peace?")], vec![build_mine()]);
    let model = Arc::new(ScriptedChatModel::new([answer.clone(), answer]));
    let llm = llm_seat(&model).with_call_reuse(false);
    let alpha_views: Arc<std::sync::Mutex<Vec<WorldView>>> = Arc::default();
    let seats = [
        SeatHandle::scripted(Watcher(alpha(), Arc::clone(&alpha_views))),
        SeatHandle::new(llm),
    ];
    let result = orchestrator(1)
        .run_tick(&seats, ctx(state()))
        .await
        .unwrap();

    assert_eq!(
        model.call_count(),
        2,
        "reuse off: one call per phase, as the Java seat did"
    );
    assert_eq!(
        result.messages,
        [Message::new(alpha(), "peace?")],
        "sent once, not once per phase"
    );
    assert_eq!(
        actions_of(&result, &beta()),
        [&build_mine()],
        "submitted once"
    );
    let seen = alpha_views.lock().unwrap();
    assert!(seen[0].inbox.is_empty());
    assert_eq!(seen[1].inbox[0].text, "peace?");
    assert_eq!(seen[1].inbox[0].from, beta());
}

#[tokio::test(start_paused = true)]
async fn the_action_phase_reuses_the_negotiation_answer_when_nothing_changed() {
    let model = Arc::new(ScriptedChatModel::new([
        reply(vec![Message::new(alpha(), "peace?")], vec![build_mine()]),
        reply(vec![], vec![Action::hold()]),
    ]));
    let result = orchestrator(1)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();

    assert_eq!(
        model.call_count(),
        1,
        "the identical prompt is not sent twice"
    );
    assert_eq!(result.messages, [Message::new(alpha(), "peace?")]);
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
}

#[tokio::test(start_paused = true)]
async fn the_action_phase_asks_again_when_the_view_changed_during_negotiation() {
    let model = Arc::new(ScriptedChatModel::new([
        reply(vec![], vec![Action::hold()]),
        reply(vec![], vec![build_mine()]),
    ]));
    // ALPHA writes to BETA in the negotiation round, so BETA's action-phase
    // view (inbox) differs from the one it negotiated on.
    let seats = [
        SeatHandle::scripted(Talker(alpha(), beta())),
        SeatHandle::new(llm_seat(&model)),
    ];
    let result = orchestrator(1)
        .run_tick(&seats, ctx(state()))
        .await
        .unwrap();

    assert_eq!(model.call_count(), 2);
    assert!(model.prompt_text(1).contains("an offer you cannot refuse"));
    assert!(!model.prompt_text(0).contains("an offer you cannot refuse"));
    assert_eq!(
        actions_of(&result, &beta()),
        [&build_mine()],
        "the informed answer wins"
    );
}

#[tokio::test(start_paused = true)]
async fn a_negotiation_timeout_is_not_reused_as_a_decision() {
    let model = Arc::new(ScriptedChatModel::with_turns([
        ScriptedTurn::Hang,
        ScriptedTurn::Reply(reply(vec![], vec![build_mine()])),
    ]));
    let result = orchestrator(1)
        .run_tick(&seats(&model), ctx(state()))
        .await
        .unwrap();
    assert_eq!(model.call_count(), 2, "the action phase asks afresh");
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
}

#[tokio::test(start_paused = true)]
async fn the_seat_routes_by_tier_and_keeps_its_config() {
    let model = Arc::new(ScriptedChatModel::default());
    let seat = llm_seat(&model);
    assert_eq!(
        seat.tier(),
        config().model_tier(),
        "no override: the config's tier"
    );
    assert_eq!(seat.config(), &config());
    assert!(seat.last_decision().is_none());

    let models = ChatModelRegistry::uniform("scripted", Arc::clone(&model) as _, 1);
    let pinned = LlmSeat::new(
        beta(),
        config(),
        Some(ModelTier::Large),
        Arc::new(models),
        Arc::new(PromptAssembler::new(PromptBudget::default())),
        Arc::new(ActionValidationLoop::new(AgentResponseParser::default())),
    );
    assert_eq!(pinned.tier(), ModelTier::Large);
    assert!(
        !format!("{pinned:?}").contains("merchant"),
        "Debug does not dump the persona"
    );
}

/// Holds, recording each view.
struct Watcher(FactionId, Arc<std::sync::Mutex<Vec<WorldView>>>);

impl Sovereign for Watcher {
    fn faction_id(&self) -> &FactionId {
        &self.0
    }
    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        self.1.lock().unwrap().push(view.clone());
        AgentResponse::hold()
    }
}

/// Holds, sending the same line to `.1` whenever its inbox is empty.
struct Talker(FactionId, FactionId);

impl Sovereign for Talker {
    fn faction_id(&self) -> &FactionId {
        &self.0
    }
    fn decide(&mut self, _: &WorldView) -> AgentResponse {
        AgentResponse::now(
            vec![Message::new(self.1.clone(), "an offer you cannot refuse")],
            vec![Action::hold()],
        )
    }
}

/// Regression (security review, finding 3): an inbox large enough to push the prompt over
/// the model's budget used to fail prompt assembly, and the seat Held. What other seats
/// write must never cost a seat its turn: the prompt is assembled without the inbox instead.
#[tokio::test(start_paused = true)]
async fn an_oversized_inbox_never_costs_the_seat_its_turn() {
    use stellar_orchestrator::view::{Inbox, InboxMessage, WorldViewBuilder};

    let model = Arc::new(ScriptedChatModel::new([reply(vec![], vec![build_mine()])]));
    let bare = PromptAssembler::new(PromptBudget::DISABLED)
        .assemble(
            &config(),
            &WorldViewBuilder::build_with_profile(
                &state(),
                &SystemAdjacency::none(),
                &beta(),
                &[],
                &BalanceProfile::small_default(),
            )
            .unwrap(),
        )
        .unwrap();
    // A budget the view alone fits in, with little to spare.
    let budget = PromptBudget::of(bare.estimated_tokens + 50);
    let seat = LlmSeat::new(
        beta(),
        config(),
        None,
        Arc::new(ChatModelRegistry::uniform(
            "scripted",
            Arc::clone(&model) as _,
            4,
        )),
        Arc::new(PromptAssembler::new(budget)),
        Arc::new(ActionValidationLoop::new(AgentResponseParser::default())),
    );
    let flood: Vec<InboxMessage> = (0..64)
        .map(|_| InboxMessage::new(alpha(), "FLOOD ".repeat(600), 0))
        .collect();
    let inbox = Inbox::from_map([(beta(), flood)].into_iter().collect());
    let seats = [
        SeatHandle::scripted(ScriptedSovereign::new(alpha())),
        SeatHandle::new(seat),
    ];
    let result = orchestrator(0)
        .run_tick(&seats, ctx(state()).with_inbox(inbox))
        .await
        .unwrap();

    assert!(result.holds.is_empty(), "{:?}", result.holds);
    assert_eq!(model.call_count(), 1, "the model was asked");
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
    assert!(!model.prompt_text(0).contains("FLOOD"));
}

/// Regression (security review, finding 5): the model seats of one match share that
/// match's model-call budget, so one match cannot hold every provider slot.
#[tokio::test(start_paused = true)]
async fn model_seats_of_a_match_share_its_gate_and_hold_when_it_never_opens() {
    let model = Arc::new(ScriptedChatModel::new([reply(vec![], vec![build_mine()])]));
    let gate = Arc::new(tokio::sync::Semaphore::new(1));
    // Another seat of the same match is mid-call and keeps the only slot.
    let busy = Arc::clone(&gate).acquire_owned().await.unwrap();
    let seats = [
        SeatHandle::scripted(ScriptedSovereign::new(alpha())),
        SeatHandle::new(llm_seat(&model).with_match_gate(Arc::clone(&gate))),
    ];
    let result = orchestrator(0)
        .run_tick(&seats, ctx(state()))
        .await
        .unwrap();
    assert_eq!(model.call_count(), 0, "no slot, no model call");
    assert!(actions_of(&result, &beta()).is_empty(), "the seat held");

    drop(busy);
    let result = orchestrator(0)
        .run_tick(&seats, ctx(state()))
        .await
        .unwrap();
    assert_eq!(model.call_count(), 1);
    assert_eq!(actions_of(&result, &beta()), [&build_mine()]);
    assert_eq!(gate.available_permits(), 1, "the slot is returned");
}
