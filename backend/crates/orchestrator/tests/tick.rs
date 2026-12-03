//! The tick orchestrator: ports of the Java `TickOrchestratorTest` and
//! `NegotiationPhaseTest`, plus failure isolation, ordering and inbox limits.
//!
//! Timing tests run on tokio's paused clock, so "ten seconds" costs nothing and
//! elapsed times are exact.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use stellar_engine::action::{Action, AgentResponse, Message};
use stellar_engine::config::BalanceProfile;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::state::{
    FactionId, GameState, MarketOrder, MarketOrderId, MarketSide, OrderStatus, PhysicalResource,
};
use stellar_orchestrator::sovereign::{ScriptedSovereign, Sovereign};
use stellar_orchestrator::tick::{
    HoldCause, PhaseCall, ScriptedSeat, Seat, SeatDecision, SeatError, SeatHandle, SeatHold,
    TickContext, TickError, TickOrchestrator, TickPhase, TickProperties, TickResult,
};
use stellar_orchestrator::view::{
    Inbox, InboxLimits, InboxMessage, SystemAdjacency, WorldView, WorldViewBuilder,
};

use common::fixtures::*;

const MS: Duration = Duration::from_millis(1);

fn ctx(state: GameState) -> TickContext {
    TickContext::new(
        state,
        BalanceProfile::small_default(),
        LaneNetwork::empty(),
        SystemAdjacency::none(),
    )
}

fn timings(negotiation: Duration, action: Duration, rounds: u32) -> TickOrchestrator {
    TickOrchestrator::new(TickProperties::new(
        Duration::from_secs(5),
        negotiation,
        action,
        rounds,
    ))
}

fn rounds(rounds: u32) -> TickOrchestrator {
    timings(Duration::from_secs(2), Duration::from_secs(2), rounds)
}

/// ALPHA and BETA, each with one system holding one empty 3-slot planet.
fn buildable_two_faction_state() -> GameState {
    state(
        vec![faction(alpha(), rich()), faction(beta(), rich())],
        vec![
            owned_system(sys_a(), alpha(), vec![empty_planet(planet_a(), 3)]),
            owned_system(sys_b(), beta(), vec![empty_planet(planet_b(), 3)]),
        ],
        vec![],
    )
}

/// One faction per id, each with a single one-slot planet.
fn n_faction_state(ids: &[FactionId]) -> GameState {
    state(
        ids.iter().map(|id| faction(id.clone(), rich())).collect(),
        ids.iter()
            .map(|id| {
                owned_system(
                    sid(&format!("sys-{id}")),
                    id.clone(),
                    vec![empty_planet(pid(&format!("p-{id}")), 1)],
                )
            })
            .collect(),
        vec![],
    )
}

/// Two factions with nothing to build (zero-slot planets), at `tick`.
fn two_faction_state(tick: i64) -> GameState {
    state(
        vec![faction(alpha(), rich()), faction(beta(), rich())],
        vec![
            owned_system(sys_a(), alpha(), vec![empty_planet(pid("p-sysA"), 0)]),
            owned_system(sys_b(), beta(), vec![empty_planet(pid("p-sysB"), 0)]),
        ],
        vec![],
    )
    .with_tick(tick)
}

fn three_faction_state() -> GameState {
    state(
        vec![
            faction(alpha(), rich()),
            faction(beta(), rich()),
            faction(gamma(), rich()),
        ],
        vec![
            owned_system(sys_a(), alpha(), vec![empty_planet(pid("p-sysA"), 0)]),
            owned_system(sys_b(), beta(), vec![empty_planet(pid("p-sysB"), 0)]),
            owned_system(sys_neutral(), gamma(), vec![empty_planet(pid("p-sysC"), 0)]),
        ],
        vec![],
    )
}

fn scripted(id: FactionId) -> SeatHandle {
    SeatHandle::scripted(ScriptedSovereign::new(id))
}

fn actors(result: &TickResult) -> Vec<&FactionId> {
    result.submitted.iter().map(|s| &s.actor).collect()
}

// ------------------------------------------------------------- test seats

/// Sleeps (cancellably), counts a completion, then holds.
struct SlowSeat {
    faction: FactionId,
    sleep: Duration,
    completions: Arc<AtomicUsize>,
}

impl SlowSeat {
    fn handle(faction: FactionId, sleep: Duration, completions: &Arc<AtomicUsize>) -> SeatHandle {
        SeatHandle::new(Self {
            faction,
            sleep,
            completions: Arc::clone(completions),
        })
    }
}

#[async_trait]
impl Seat for SlowSeat {
    fn faction_id(&self) -> &FactionId {
        &self.faction
    }

    async fn decide(&mut self, _: &TickContext, _: PhaseCall) -> Result<SeatDecision, SeatError> {
        tokio::time::sleep(self.sleep).await;
        self.completions.fetch_add(1, Ordering::SeqCst);
        Ok(SeatDecision::new(vec![Action::hold()], Vec::new()))
    }
}

/// Plays a scripted bot, but only after `delays[n]` on its n-th call.
struct DelayedSeat {
    inner: ScriptedSeat,
    delays: Vec<Duration>,
    calls: usize,
}

impl DelayedSeat {
    fn handle(id: FactionId, delays: &[Duration]) -> SeatHandle {
        SeatHandle::new(Self {
            inner: ScriptedSeat::new(ScriptedSovereign::new(id)),
            delays: delays.to_vec(),
            calls: 0,
        })
    }
}

#[async_trait]
impl Seat for DelayedSeat {
    fn faction_id(&self) -> &FactionId {
        self.inner.faction_id()
    }

    async fn decide(
        &mut self,
        ctx: &TickContext,
        call: PhaseCall,
    ) -> Result<SeatDecision, SeatError> {
        let delay = self.delays.get(self.calls).copied().unwrap_or_default();
        self.calls += 1;
        tokio::time::sleep(delay).await;
        self.inner.decide(ctx, call).await
    }
}

enum Misbehaviour {
    Panic,
    Fail,
}

struct BrokenSeat(FactionId, Misbehaviour);

#[async_trait]
impl Seat for BrokenSeat {
    fn faction_id(&self) -> &FactionId {
        &self.0
    }

    async fn decide(&mut self, _: &TickContext, _: PhaseCall) -> Result<SeatDecision, SeatError> {
        match self.1 {
            Misbehaviour::Panic => panic!("a seat's brain exploded (expected in this test)"),
            Misbehaviour::Fail => Err(SeatError::Other("no brain attached".to_owned())),
        }
    }
}

/// A bot that records every view it is shown, always holds, and says its line
/// (once) to `to`.
struct Recorder {
    id: FactionId,
    line: Option<(FactionId, String)>,
    seen: Arc<Mutex<Vec<WorldView>>>,
    chatter: usize,
}

type Views = Arc<Mutex<Vec<WorldView>>>;

fn views() -> Views {
    Arc::new(Mutex::new(Vec::new()))
}

fn silent(id: FactionId, seen: &Views) -> SeatHandle {
    SeatHandle::scripted(Recorder {
        id,
        line: None,
        seen: Arc::clone(seen),
        chatter: 0,
    })
}

fn sender(id: FactionId, to: FactionId, text: &str) -> SeatHandle {
    SeatHandle::scripted(Recorder {
        id,
        line: Some((to, text.to_owned())),
        seen: views(),
        chatter: 0,
    })
}

/// Sends `count` copies of a message to `to` on every call.
fn spammer(id: FactionId, to: FactionId, text: &str, count: usize) -> SeatHandle {
    SeatHandle::scripted(Recorder {
        id,
        line: Some((to, text.to_owned())),
        seen: views(),
        chatter: count,
    })
}

impl Sovereign for Recorder {
    fn faction_id(&self) -> &FactionId {
        &self.id
    }

    fn decide(&mut self, view: &WorldView) -> AgentResponse {
        self.seen.lock().unwrap().push(view.clone());
        let messages = match (&self.line, self.chatter) {
            (Some((to, text)), 0) => {
                let message = Message::new(to.clone(), text.clone());
                self.line = None;
                vec![message]
            }
            (Some((to, text)), n) => vec![Message::new(to.clone(), text.clone()); n],
            (None, _) => Vec::new(),
        };
        AgentResponse::now(messages, vec![Action::hold()])
    }
}

// ----------------------------------------------------- TickOrchestratorTest

#[tokio::test(start_paused = true)]
async fn a_slow_agent_never_stalls_the_tick() {
    let state = buildable_two_faction_state();
    let completions = Arc::new(AtomicUsize::new(0));
    let seats = [
        scripted(alpha()),
        SlowSeat::handle(beta(), Duration::from_secs(10), &completions),
    ];
    let orchestrator = timings(50 * MS, 300 * MS, 0);

    let started = Instant::now();
    let result = orchestrator
        .run_tick(&seats, ctx(state.clone()))
        .await
        .unwrap();

    assert_eq!(
        started.elapsed(),
        300 * MS,
        "the tick ends at the deadline, not at the slow brain"
    );
    assert_eq!(
        completions.load(Ordering::SeqCst),
        0,
        "the slow brain was cancelled"
    );
    assert_eq!(result.tick, state.tick);
    assert!(!result.submitted.is_empty());
    assert!(
        actors(&result).iter().all(|a| **a == alpha()),
        "only ALPHA submitted"
    );
    assert_eq!(
        result.holds,
        [SeatHold {
            faction: beta(),
            phase: TickPhase::Action,
            cause: HoldCause::Timeout
        }]
    );
    // ... and it stays cancelled: nothing completes later in the background.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(completions.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn a_bot_that_finishes_within_the_deadline_contributes_its_actions() {
    let completions = Arc::new(AtomicUsize::new(0));
    let seats = [
        scripted(alpha()),
        SlowSeat::handle(beta(), 100 * MS, &completions),
    ];
    let started = Instant::now();
    let result = timings(50 * MS, Duration::from_secs(5), 0)
        .run_tick(&seats, ctx(buildable_two_faction_state()))
        .await
        .unwrap();
    assert_eq!(completions.load(Ordering::SeqCst), 1);
    assert!(result.holds.is_empty());
    assert!(
        actors(&result).contains(&&beta()),
        "BETA's (Hold) action was submitted"
    );
    assert_eq!(
        started.elapsed(),
        100 * MS,
        "the phase ends when the last seat answers"
    );
}

#[tokio::test(start_paused = true)]
async fn the_same_bot_is_cancelled_under_a_short_deadline() {
    let completions = Arc::new(AtomicUsize::new(0));
    let seats = [
        scripted(alpha()),
        SlowSeat::handle(beta(), Duration::from_secs(5), &completions),
    ];
    timings(10 * MS, 10 * MS, 0)
        .run_tick(&seats, ctx(buildable_two_faction_state()))
        .await
        .unwrap();
    assert_eq!(completions.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resolution_is_deterministic_across_runs_despite_concurrent_gathering() {
    let seats = [scripted(alpha()), scripted(beta())];
    let orchestrator = timings(50 * MS, Duration::from_secs(2), 0);
    let mut first = None;
    for run in 0..25 {
        // Fresh bots would decide the same; the same seats are reused on purpose.
        let result = orchestrator
            .run_tick(&seats, ctx(buildable_two_faction_state()))
            .await
            .unwrap();
        let hash = sha256_hex(&result.resolved_state);
        assert_eq!(
            first.get_or_insert_with(|| hash.clone()),
            &hash,
            "run {run}"
        );
    }
}

async fn play_several_ticks(orchestrator: &TickOrchestrator, ticks: usize) -> Vec<String> {
    let seats = [scripted(beta()), scripted(alpha())];
    let mut state = buildable_two_faction_state();
    let mut hashes = Vec::new();
    for _ in 0..ticks {
        let result = orchestrator.run_tick(&seats, ctx(state)).await.unwrap();
        hashes.push(sha256_hex(&result.resolved_state));
        state = result.resolved_state.with_tick(result.tick + 1);
    }
    hashes
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn multi_tick_run_is_deterministic_per_seed() {
    let orchestrator = timings(50 * MS, Duration::from_secs(2), 1);
    let a = play_several_ticks(&orchestrator, 6).await;
    let b = play_several_ticks(&orchestrator, 6).await;
    assert_eq!(a, b);
    assert_eq!(a.len(), 6);
}

#[tokio::test(start_paused = true)]
async fn n_slow_agents_complete_in_bounded_time() {
    let completions = Arc::new(AtomicUsize::new(0));
    let ids: Vec<FactionId> = (0..200).map(|i| fid(&format!("f{i:03}"))).collect();
    let seats: Vec<SeatHandle> = ids
        .iter()
        .map(|id| SlowSeat::handle(id.clone(), Duration::from_secs(10), &completions))
        .collect();
    let started = Instant::now();
    let result = timings(50 * MS, 400 * MS, 0)
        .run_tick(&seats, ctx(n_faction_state(&ids)))
        .await
        .unwrap();
    assert_eq!(
        started.elapsed(),
        400 * MS,
        "one shared deadline, not 200 serial ones"
    );
    assert_eq!(completions.load(Ordering::SeqCst), 0);
    assert!(result.submitted.is_empty());
    assert_eq!(result.holds.len(), 200);
    assert!(result.holds.iter().all(|h| h.cause == HoldCause::Timeout));
    assert!(
        result.holds.windows(2).all(|w| w[0].faction < w[1].faction),
        "reported in seat order"
    );
}

/// The same load on real threads and the real clock: the wall-clock bound holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn n_slow_agents_complete_in_bounded_wall_clock_time() {
    let completions = Arc::new(AtomicUsize::new(0));
    let ids: Vec<FactionId> = (0..200).map(|i| fid(&format!("f{i:03}"))).collect();
    let mut seats: Vec<SeatHandle> = ids
        .iter()
        .skip(1)
        .map(|id| SlowSeat::handle(id.clone(), Duration::from_secs(30), &completions))
        .collect();
    seats.push(scripted(ids[0].clone()));
    let started = std::time::Instant::now();
    let result = timings(50 * MS, 300 * MS, 1)
        .run_tick(&seats, ctx(n_faction_state(&ids)))
        .await
        .unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
    assert!(
        elapsed >= 350 * MS,
        "both phases wait for their deadline: {elapsed:?}"
    );
    assert_eq!(completions.load(Ordering::SeqCst), 0);
    assert!(actors(&result).iter().all(|a| **a == ids[0]));
    assert!(
        !result.submitted.is_empty(),
        "the one fast seat still played"
    );
    assert_eq!(result.holds.len(), 199 * 2);
}

// -------------------------------------------------------- failure isolation

#[tokio::test(start_paused = true)]
async fn the_deadline_is_shared_by_the_phase_not_granted_per_seat() {
    let completions = Arc::new(AtomicUsize::new(0));
    let ids = [fid("a"), fid("b"), fid("c")];
    let seats = [
        SlowSeat::handle(ids[0].clone(), 200 * MS, &completions),
        SlowSeat::handle(ids[1].clone(), 299 * MS, &completions),
        SlowSeat::handle(ids[2].clone(), 301 * MS, &completions),
    ];
    let started = Instant::now();
    let result = timings(MS, 300 * MS, 0)
        .run_tick(&seats, ctx(n_faction_state(&ids)))
        .await
        .unwrap();
    assert_eq!(started.elapsed(), 300 * MS);
    assert_eq!(completions.load(Ordering::SeqCst), 2);
    assert_eq!(actors(&result), [&ids[0], &ids[1]]);
    assert_eq!(result.holds.len(), 1);
    assert_eq!(result.holds[0].faction, ids[2]);
}

#[tokio::test(start_paused = true)]
async fn a_panicking_or_failing_seat_holds_and_the_tick_proceeds() {
    let state = buildable_two_faction_state()
        .with_faction(faction(gamma(), rich()))
        .with_system(owned_system(
            sid("sysG"),
            gamma(),
            vec![empty_planet(pid("planetG"), 3)],
        ));
    let seats = [
        SeatHandle::new(BrokenSeat(alpha(), Misbehaviour::Panic)),
        scripted(beta()),
        SeatHandle::new(BrokenSeat(gamma(), Misbehaviour::Fail)),
    ];
    let started = Instant::now();
    let result = rounds(1).run_tick(&seats, ctx(state)).await.unwrap();

    assert!(
        started.elapsed() < MS,
        "failures are noticed at once, not at the deadline"
    );
    assert!(!result.submitted.is_empty());
    assert!(actors(&result).iter().all(|a| **a == beta()));
    let hold = |faction, phase, cause| SeatHold {
        faction,
        phase,
        cause,
    };
    let negotiation = TickPhase::Negotiation { round: 0 };
    assert_eq!(
        result.holds,
        [
            hold(alpha(), negotiation, HoldCause::Panic),
            hold(gamma(), negotiation, HoldCause::Error),
            hold(alpha(), TickPhase::Action, HoldCause::Panic),
            hold(gamma(), TickPhase::Action, HoldCause::Error),
        ]
    );
    // The same (still broken) seats can be driven again.
    let again = rounds(0)
        .run_tick(
            &seats,
            ctx(result.resolved_state.with_tick(result.tick + 1)),
        )
        .await
        .unwrap();
    assert_eq!(again.holds.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_seat_is_usable_on_the_next_phase_and_tick() {
    // BETA sleeps through negotiation of tick 0, then answers promptly.
    let seats = [
        scripted(alpha()),
        DelayedSeat::handle(beta(), &[Duration::from_secs(30)]),
    ];
    let orchestrator = timings(100 * MS, 100 * MS, 1);

    let first = orchestrator
        .run_tick(&seats, ctx(buildable_two_faction_state()))
        .await
        .unwrap();
    assert_eq!(
        first.holds,
        [SeatHold {
            faction: beta(),
            phase: TickPhase::Negotiation { round: 0 },
            cause: HoldCause::Timeout
        }]
    );
    assert!(
        actors(&first).contains(&&beta()),
        "cancelled in negotiation, it still acted"
    );

    let second = orchestrator
        .run_tick(&seats, ctx(first.resolved_state.with_tick(first.tick + 1)))
        .await
        .unwrap();
    assert!(second.holds.is_empty());

    // Identical to a run in which BETA was never slow.
    let reference = [scripted(alpha()), scripted(beta())];
    let r1 = orchestrator
        .run_tick(&reference, ctx(buildable_two_faction_state()))
        .await
        .unwrap();
    let r2 = orchestrator
        .run_tick(&reference, ctx(r1.resolved_state.with_tick(r1.tick + 1)))
        .await
        .unwrap();
    assert_eq!(second.resolved_state, r2.resolved_state);
    assert_eq!(second.submitted, r2.submitted);
}

#[tokio::test(start_paused = true)]
async fn the_batch_is_ordered_by_faction_whatever_the_completion_or_seat_order() {
    let ids = [fid("a"), fid("b"), fid("c"), fid("d")];
    let state = n_faction_state(&ids);
    let baseline = rounds(0)
        .run_tick(
            &ids.iter().cloned().map(scripted).collect::<Vec<_>>(),
            ctx(state.clone()),
        )
        .await
        .unwrap();
    // Every seat acts (more than once each), grouped by ascending faction id.
    let mut order = actors(&baseline);
    assert!(order.len() > ids.len());
    order.dedup();
    assert_eq!(order, ids.iter().collect::<Vec<_>>());

    // "a" answers last, "d" first; the seat list is shuffled as well.
    let delays = [40, 30, 20, 10];
    let mut seats: Vec<SeatHandle> = ids
        .iter()
        .zip(delays)
        .map(|(id, ms)| DelayedSeat::handle(id.clone(), &[ms * MS]))
        .collect();
    seats.swap(0, 2);
    seats.swap(1, 3);
    let shuffled = rounds(0).run_tick(&seats, ctx(state)).await.unwrap();

    assert_eq!(shuffled.submitted, baseline.submitted);
    assert_eq!(shuffled.resolved_state, baseline.resolved_state);
    assert_eq!(shuffled.events, baseline.events);
}

#[tokio::test]
async fn bad_seatings_are_rejected_before_anything_runs() {
    let orchestrator = rounds(1);
    let state = buildable_two_faction_state();
    assert_eq!(
        orchestrator
            .run_tick(&[], ctx(state.clone()))
            .await
            .unwrap_err(),
        TickError::NoSeats
    );
    let seats = [scripted(alpha()), scripted(beta()), scripted(alpha())];
    assert_eq!(
        orchestrator
            .run_tick(&seats, ctx(state.clone()))
            .await
            .unwrap_err(),
        TickError::DuplicateSeat(alpha())
    );
    // A seat for a faction that is not in the state fails alone.
    let seats = [scripted(alpha()), scripted(fid("ghost"))];
    let result = orchestrator.run_tick(&seats, ctx(state)).await.unwrap();
    assert!(
        result
            .holds
            .iter()
            .all(|h| h.faction == fid("ghost") && h.cause == HoldCause::Error)
    );
    assert_eq!(result.holds.len(), 2);
    assert!(!result.submitted.is_empty());
}

#[tokio::test]
async fn seat_memory_can_be_snapshotted_and_restored_through_the_handle() {
    let seat = scripted(alpha());
    let snapshot = seat.snapshot().await;
    assert_eq!(snapshot["phase"], "FORTIFY");
    seat.restore(&serde_json::json!({"coloniseTarget": "sysN", "phase": "COLONISE"}))
        .await
        .unwrap();
    assert_eq!(seat.snapshot().await["coloniseTarget"], "sysN");
    assert!(seat.restore(&serde_json::json!(17)).await.is_err());
    assert_eq!(seat.faction_id(), &alpha());
}

#[test]
fn tick_properties_read_humantime_durations_and_default_sanely() {
    let defaults = TickProperties::default();
    assert_eq!(defaults.interval, Duration::from_secs(5));
    assert_eq!(defaults.negotiation_timeout, Duration::from_secs(3));
    assert_eq!(defaults.action_timeout, Duration::from_secs(8));
    assert_eq!(defaults.negotiation_rounds, 1);

    let parsed: TickProperties = serde_json::from_value(serde_json::json!({
        "interval": "2s", "negotiation_timeout": "750ms", "negotiation_rounds": 3
    }))
    .unwrap();
    assert_eq!(parsed.interval, Duration::from_secs(2));
    assert_eq!(parsed.negotiation_timeout, 750 * MS);
    assert_eq!(
        parsed.action_timeout,
        Duration::from_secs(8),
        "missing keys keep their default"
    );
    assert_eq!(parsed.negotiation_rounds, 3);
}

// ----------------------------------------------------- NegotiationPhaseTest

#[tokio::test]
async fn a_message_from_a_to_b_reaches_bs_next_tick_view() {
    let beta_views = views();
    let seats = [
        sender(alpha(), beta(), "trade-me-energy"),
        silent(beta(), &beta_views),
    ];
    let orchestrator = rounds(1);

    let t0 = orchestrator
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();
    assert_eq!(t0.messages, [Message::new(beta(), "trade-me-energy")]);

    // `outbox` is this tick's mail with senders attached: the next tick's inbox.
    let next = t0.resolved_state.with_tick(t0.tick + 1);
    orchestrator
        .run_tick(&seats, ctx(next).with_inbox(t0.outbox))
        .await
        .unwrap();

    let seen = beta_views.lock().unwrap();
    let latest = seen.last().unwrap();
    assert_eq!(
        latest.inbox,
        [InboxMessage::new(alpha(), "trade-me-energy", 0)]
    );
}

#[tokio::test]
async fn a_round_one_message_is_visible_in_round_two_of_the_same_tick() {
    let beta_views = views();
    let seats = [
        sender(alpha(), beta(), "round1-hello"),
        silent(beta(), &beta_views),
    ];
    rounds(2)
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();

    let seen = beta_views.lock().unwrap();
    assert_eq!(seen.len(), 3, "2 negotiation rounds + 1 action phase");
    assert!(seen[0].inbox.is_empty(), "round 0: nothing delivered yet");
    assert_eq!(seen[1].inbox.len(), 1);
    assert_eq!(seen[1].inbox[0].text, "round1-hello");
    assert_eq!(seen[2].inbox.len(), 1, "action phase: still delivered");
}

#[tokio::test]
async fn round_count_is_read_from_config() {
    for n in [0u32, 1, 3] {
        let alpha_views = views();
        let seats = [silent(alpha(), &alpha_views), silent(beta(), &views())];
        rounds(n)
            .run_tick(&seats, ctx(two_faction_state(0)))
            .await
            .unwrap();
        assert_eq!(
            alpha_views.lock().unwrap().len(),
            n as usize + 1,
            "rounds={n}"
        );
    }
}

#[tokio::test]
async fn with_zero_rounds_an_action_phase_message_goes_to_the_outbox() {
    // No negotiation round exists to read it, so it is next tick's mail.
    let seats = [sender(alpha(), beta(), "late"), silent(beta(), &views())];
    let result = rounds(0)
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();
    assert_eq!(result.messages, [Message::new(beta(), "late")]);
    assert_eq!(
        result.outbox.for_recipient(&beta()),
        [InboxMessage::new(alpha(), "late", 0)]
    );
}

/// Submits one `SendMessage` action to `to` on its first call, then holds.
struct Mailer {
    id: FactionId,
    to: Option<FactionId>,
}

impl Sovereign for Mailer {
    fn faction_id(&self) -> &FactionId {
        &self.id
    }

    fn decide(&mut self, _view: &WorldView) -> AgentResponse {
        let actions = self.to.take().map_or_else(
            || vec![Action::hold()],
            |to| {
                vec![Action::SendMessage {
                    to,
                    text: "by action".to_owned(),
                }]
            },
        );
        AgentResponse::now(Vec::new(), actions)
    }
}

#[tokio::test]
async fn a_send_message_action_is_delivered_once_with_its_sender_when_the_outbox_is_threaded() {
    let beta_views = views();
    let seats = [
        SeatHandle::scripted(Mailer {
            id: alpha(),
            to: Some(beta()),
        }),
        silent(beta(), &beta_views),
    ];
    let orchestrator = rounds(0);

    let first = orchestrator
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();
    // Still in the replay log (the resolver ignores it), and now also mail.
    assert!(
        first
            .submitted
            .iter()
            .any(|s| matches!(s.action, Action::SendMessage { .. }))
    );
    assert_eq!(
        first.outbox.for_recipient(&beta()),
        [InboxMessage::new(alpha(), "by action", 0)]
    );
    assert!(beta_views.lock().unwrap().last().unwrap().inbox.is_empty());

    // The caller threads the outbox into the next tick: beta reads it there.
    let second = orchestrator
        .run_tick(
            &seats,
            ctx(two_faction_state(1)).with_inbox(first.outbox.clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        beta_views.lock().unwrap().last().unwrap().inbox,
        [InboxMessage::new(alpha(), "by action", 0)]
    );
    // ...and only there: the next outbox starts empty.
    assert!(second.outbox.is_empty());
    assert!(second.messages.is_empty());
}

#[tokio::test]
async fn an_invalid_send_message_action_is_not_delivered() {
    // To yourself: the validator rejects it, so it is neither batch nor mail.
    let seats = [
        SeatHandle::scripted(Mailer {
            id: alpha(),
            to: Some(alpha()),
        }),
        silent(beta(), &views()),
    ];
    let result = rounds(0)
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();
    assert!(result.outbox.is_empty());
    assert!(
        !result
            .submitted
            .iter()
            .any(|s| matches!(s.action, Action::SendMessage { .. }))
    );
}

#[tokio::test]
async fn a_pending_offer_persists_and_stays_visible_until_expiry() {
    let offer_id = MarketOrderId::new("offer-1");
    let expires = 3;
    let mut state = two_faction_state(0).with_market_order(MarketOrder {
        id: offer_id.clone(),
        hub_system: sys_a(),
        faction: alpha(),
        side: MarketSide::Sell,
        resource: PhysicalResource::Energy,
        quantity: 100.0,
        price: 5.0,
        placed_tick: 0,
        expires_tick: expires,
        addressee: Some(beta()),
        status: OrderStatus::Open,
    });
    let beta_views = views();
    let seats = [silent(alpha(), &views()), silent(beta(), &beta_views)];
    let orchestrator = rounds(0);
    for tick in 0..=expires {
        let result = orchestrator.run_tick(&seats, ctx(state)).await.unwrap();
        let seen = beta_views.lock().unwrap();
        let offers = &seen.last().unwrap().pending_offers;
        assert_eq!(offers.len(), 1, "tick {tick}");
        assert_eq!(offers[0].id, offer_id);
        assert_eq!(offers[0].from, alpha());
        assert_eq!(offers[0].expires_tick, expires);
        state = result.resolved_state.with_tick(result.tick + 1);
    }
    assert!(state.market_orders.contains_key(&offer_id));
}

#[tokio::test]
async fn free_text_has_no_mechanical_effect() {
    let orchestrator = rounds(2);
    let chatty = orchestrator
        .run_tick(
            &[
                sender(alpha(), beta(), "give-me-everything"),
                silent(beta(), &views()),
            ],
            ctx(two_faction_state(0)),
        )
        .await
        .unwrap();
    let quiet = orchestrator
        .run_tick(
            &[silent(alpha(), &views()), silent(beta(), &views())],
            ctx(two_faction_state(0)),
        )
        .await
        .unwrap();
    assert!(!chatty.messages.is_empty());
    assert!(quiet.messages.is_empty());
    assert_eq!(chatty.resolved_state, quiet.resolved_state);
    assert_eq!(chatty.submitted, quiet.submitted);
}

#[test]
fn builder_surfaces_delivered_inbox_to_the_recipient_only() {
    let state = two_faction_state(0);
    let for_beta = [InboxMessage::new(alpha(), "psst", 0)];
    let none = SystemAdjacency::none();
    let beta_view = WorldViewBuilder::build(&state, &none, &beta(), &for_beta).unwrap();
    assert_eq!(beta_view.inbox, for_beta);
    let alpha_view = WorldViewBuilder::build(&state, &none, &alpha(), &[]).unwrap();
    assert!(alpha_view.inbox.is_empty());
}

// ------------------------------------------------------- messages and inbox

#[tokio::test]
async fn the_outbox_attributes_each_message_to_its_sender() {
    let state = two_faction_state(4)
        .with_faction(faction(gamma(), rich()))
        .with_system(owned_system(
            sid("sysG"),
            gamma(),
            vec![empty_planet(pid("p-sysG"), 0)],
        ));
    let gamma_views = views();
    let seats = [
        silent(gamma(), &gamma_views),
        sender(beta(), gamma(), "from beta"),
        sender(alpha(), gamma(), "from alpha"),
    ];
    let result = rounds(1).run_tick(&seats, ctx(state)).await.unwrap();

    // Sender order is faction order, not seat order.
    assert_eq!(
        result.outbox.for_recipient(&gamma()),
        [
            InboxMessage::new(alpha(), "from alpha", 4),
            InboxMessage::new(beta(), "from beta", 4),
        ]
    );
    assert_eq!(result.outbox.len(), 2);
    assert_eq!(result.messages.len(), 2);
    // The action phase of the same tick already saw both.
    assert_eq!(gamma_views.lock().unwrap().last().unwrap().inbox.len(), 2);
}

#[tokio::test]
async fn an_inbox_handed_in_is_delivered_ahead_of_this_ticks_messages() {
    let beta_views = views();
    let seats = [sender(alpha(), beta(), "new"), silent(beta(), &beta_views)];
    let carried = Inbox::empty().route(&alpha(), &[Message::new(beta(), "old")], 0);
    let result = rounds(1)
        .run_tick(&seats, ctx(two_faction_state(1)).with_inbox(carried))
        .await
        .unwrap();
    let seen = beta_views.lock().unwrap();
    assert_eq!(seen[0].inbox, [InboxMessage::new(alpha(), "old", 0)]);
    assert_eq!(
        seen[1].inbox,
        [
            InboxMessage::new(alpha(), "old", 0),
            InboxMessage::new(alpha(), "new", 1)
        ]
    );
    // The outbox holds only what was sent this tick.
    assert_eq!(
        result.outbox.for_recipient(&beta()),
        [InboxMessage::new(alpha(), "new", 1)]
    );
}

#[tokio::test]
async fn messages_sent_in_the_action_phase_are_next_ticks_mail() {
    // With one round, the spammer talks in negotiation AND in the action phase;
    // both are attributed mail. A seat that does not want to repeat itself must
    // not say the same thing in both phases.
    let seats = [spammer(alpha(), beta(), "hi", 1), silent(beta(), &views())];
    let result = rounds(1)
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();
    assert_eq!(result.messages.len(), 2);
    assert_eq!(
        result.outbox.for_recipient(&beta()),
        [
            InboxMessage::new(alpha(), "hi", 0),
            InboxMessage::new(alpha(), "hi", 0)
        ]
    );
}

#[tokio::test]
async fn a_spammer_cannot_grow_an_inbox_or_a_message_without_bound() {
    let beta_views = views();
    let long = "é".repeat(50);
    let seats = [
        spammer(alpha(), beta(), &long, 40),
        silent(beta(), &beta_views),
    ];
    let properties = TickProperties {
        negotiation_rounds: 3,
        inbox_limits: InboxLimits {
            max_messages_per_recipient: 5,
            max_text_units: 8,
            ..InboxLimits::UNLIMITED
        },
        ..TickProperties::default()
    };
    let result = TickOrchestrator::new(properties)
        .run_tick(&seats, ctx(two_faction_state(0)))
        .await
        .unwrap();

    let seen = beta_views.lock().unwrap();
    let delivered = &seen.last().unwrap().inbox;
    assert_eq!(delivered.len(), 5, "quota per recipient");
    assert!(
        delivered.iter().all(|m| m.text == "é".repeat(8)),
        "text cut at the cap"
    );
    assert_eq!(result.outbox.for_recipient(&beta()).len(), 5);

    // The defaults are bounded too.
    let limits = InboxLimits::default();
    assert_eq!(limits.max_messages_per_recipient, 64);
    assert_eq!(limits.max_text_units, 4000);
}

/// Regression (security review, finding 3): one seat could fill a rival's inbox (64
/// messages of 4000 units each) every tick, pushing the rival's prompt over its budget —
/// which made the rival Hold. A sender is now capped per recipient per tick, mail goes to
/// seated factions only, and an inbox over its text budget is trimmed fairly per sender.
#[tokio::test]
async fn a_flooding_seat_cannot_crowd_a_rivals_inbox() {
    let beta_views = views();
    let long = "x".repeat(900);
    let seats = [
        spammer(alpha(), beta(), &long, 40),
        silent(beta(), &beta_views),
        sender(gamma(), beta(), "a short, honest offer"),
    ];
    let properties = TickProperties {
        negotiation_rounds: 3,
        ..TickProperties::default()
    };
    let limits = properties.inbox_limits;
    assert_eq!(limits.max_messages_per_sender, 4);
    assert_eq!(limits.max_inbox_units, 4000);
    let result = TickOrchestrator::new(properties)
        .run_tick(&seats, ctx(three_faction_state()))
        .await
        .unwrap();

    for inbox in [
        beta_views.lock().unwrap().last().unwrap().inbox.clone(),
        result.outbox.for_recipient(&beta()).to_vec(),
    ] {
        let from = |who: &FactionId| inbox.iter().filter(|m| &m.from == who).count();
        assert!(from(&alpha()) <= 4, "per sender, per recipient, per tick");
        assert_eq!(from(&gamma()), 1, "the quiet sender is heard in full");
        assert!(
            inbox
                .iter()
                .any(|m| m.from == gamma() && m.text == "a short, honest offer")
        );
        let total: usize = inbox.iter().map(|m| m.text.encode_utf16().count()).sum();
        assert!(total <= 4000, "{total}");
    }
}

#[test]
fn an_inbox_over_budget_is_trimmed_fairly_and_mail_goes_to_seated_factions_only() {
    use std::collections::BTreeSet;
    let seated: BTreeSet<FactionId> = [alpha(), beta(), gamma()].into_iter().collect();
    let limits = InboxLimits {
        max_inbox_units: 100,
        ..InboxLimits::default()
    };
    let shout = "A".repeat(80);
    let inbox = Inbox::empty()
        .route_seated(
            &alpha(),
            &[
                Message::new(beta(), shout.clone()),
                Message::new(beta(), shout.clone()),
                Message::new(beta(), shout.clone()),
            ],
            3,
            limits,
            &seated,
        )
        .route_seated(
            &gamma(),
            &[Message::new(beta(), "g".repeat(30))],
            3,
            limits,
            &seated,
        );
    let held = inbox.for_recipient(&beta());
    let units = |who: &FactionId| -> usize {
        held.iter()
            .filter(|m| &m.from == who)
            .map(|m| m.text.len())
            .sum()
    };
    // gamma is under its share (50) and keeps everything; alpha gets what is left (70) and
    // loses its newest text first.
    assert_eq!(units(&gamma()), 30);
    assert_eq!(units(&alpha()), 70);
    assert_eq!(
        held[0].text,
        "A".repeat(70),
        "the oldest message survives, cut"
    );
    assert_eq!(held.len(), 2);

    // The same bytes in, the same inbox out (determinism), whatever the arrival order.
    let again = Inbox::empty()
        .route_seated(
            &gamma(),
            &[Message::new(beta(), "g".repeat(30))],
            3,
            limits,
            &seated,
        )
        .route_seated(
            &alpha(),
            &[
                Message::new(beta(), shout.clone()),
                Message::new(beta(), shout.clone()),
            ],
            3,
            limits,
            &seated,
        );
    assert_eq!(
        again
            .for_recipient(&beta())
            .iter()
            .map(|m| (m.from.clone(), m.text.len()))
            .collect::<Vec<_>>(),
        vec![(gamma(), 30), (alpha(), 70)]
    );

    // Unseated and absurd recipients get no mailbox at all.
    let ghost = FactionId::new("nobody");
    let absurd = FactionId::new("z".repeat(10_000));
    let routed = Inbox::empty().route_seated(
        &alpha(),
        &[
            Message::new(ghost.clone(), "hello?"),
            Message::new(absurd.clone(), "hello?"),
            Message::new(beta(), "hello"),
        ],
        3,
        limits,
        &seated,
    );
    assert_eq!(routed.len(), 1);
    assert!(routed.by_recipient().keys().all(|to| to == &beta()));

    // A sender's quota is per recipient and per tick.
    let five = vec![Message::new(beta(), "hi"); 5];
    let capped = Inbox::empty()
        .route_seated(&alpha(), &five, 3, limits, &seated)
        .route_seated(&alpha(), &five, 3, limits, &seated);
    assert_eq!(capped.for_recipient(&beta()).len(), 4);
    let next_tick = capped.route_seated(&alpha(), &five, 4, limits, &seated);
    assert_eq!(next_tick.for_recipient(&beta()).len(), 8);
}

#[test]
fn inbox_routing_is_by_recipient_in_delivery_order_and_cuts_on_character_boundaries() {
    let inbox = Inbox::of(
        [
            (
                &alpha(),
                &[Message::new(beta(), "one"), Message::new(gamma(), "two")][..],
            ),
            (&gamma(), &[Message::new(beta(), "three")][..]),
        ],
        9,
    );
    assert_eq!(
        inbox.for_recipient(&beta()),
        [
            InboxMessage::new(alpha(), "one", 9),
            InboxMessage::new(gamma(), "three", 9)
        ]
    );
    assert_eq!(inbox.for_recipient(&gamma()).len(), 1);
    assert!(inbox.for_recipient(&alpha()).is_empty());
    assert_eq!(inbox.len(), 3);

    // An astral character is two UTF-16 units: it is dropped whole, never split.
    let limits = InboxLimits {
        max_messages_per_recipient: 2,
        max_text_units: 3,
        ..InboxLimits::UNLIMITED
    };
    let cut =
        Inbox::empty().route_within(&alpha(), &[Message::new(beta(), "ab\u{1F680}c")], 0, limits);
    assert_eq!(cut.for_recipient(&beta())[0].text, "ab");

    // Serialises as a plain recipient -> messages map and round-trips.
    let value = serde_json::to_value(&inbox).unwrap();
    assert_eq!(value["gamma"][0]["from"], "alpha");
    assert_eq!(serde_json::from_value::<Inbox>(value).unwrap(), inbox);
}
