//! Diplomatic state: treaties proposed, accepted, declined and broken; wars
//! declared; tribute moved through the ledger.

use std::collections::BTreeMap;

use stellar_engine::action::Action;
use stellar_engine::hash::sha256_hex;
use stellar_engine::map::LaneNetwork;
use stellar_engine::resolve::{Resolver, SubmittedAction};
use stellar_engine::state::{
    GameState, ResourceBundle, Treaty, TreatyId, TreatyStatus, TreatyType,
};
use stellar_engine::testkit::resolve::{alpha, base_state, beta, diplomacy_profile};

fn t1() -> TreatyId {
    TreatyId::new("t1")
}

fn resolve(before: GameState, actions: &[SubmittedAction]) -> GameState {
    let seed = before.game_seed;
    Resolver::resolve(
        before,
        actions,
        &diplomacy_profile(),
        seed,
        &LaneNetwork::empty(),
    )
}

fn with_treaty(treaty_type: TreatyType, status: TreatyStatus, expires: i64) -> GameState {
    base_state().with_treaty(Treaty {
        id: t1(),
        treaty_type,
        parties: vec![alpha(), beta()],
        terms: BTreeMap::new(),
        signed_tick: 0,
        expires_tick: expires,
        status,
    })
}

fn propose(treaty_type: TreatyType) -> SubmittedAction {
    SubmittedAction::new(
        alpha(),
        Action::ProposeTreaty {
            to: beta(),
            treaty_type,
            terms: BTreeMap::new(),
            duration: Some(20),
        },
        0,
    )
}

fn break_t1() -> SubmittedAction {
    SubmittedAction::new(alpha(), Action::BreakTreaty { treaty_id: t1() }, 0)
}

fn tribute(
    from: stellar_engine::state::FactionId,
    to: stellar_engine::state::FactionId,
    dues: ResourceBundle,
    order: u32,
) -> SubmittedAction {
    SubmittedAction::new(
        from,
        Action::Tribute {
            to,
            resources: dues,
        },
        order,
    )
}

#[test]
fn accept_treaty_activates_proposed_treaty() {
    let before = with_treaty(TreatyType::NonAggression, TreatyStatus::Proposed, 100);
    let after = resolve(
        before,
        &[SubmittedAction::new(
            beta(),
            Action::AcceptTreaty { treaty_id: t1() },
            0,
        )],
    );
    assert_eq!(after.treaties[&t1()].status, TreatyStatus::Active);
}

#[test]
fn decline_treaty_closes_proposal_without_activating() {
    let before = with_treaty(TreatyType::Alliance, TreatyStatus::Proposed, 100);
    let after = resolve(
        before,
        &[SubmittedAction::new(
            beta(),
            Action::DeclineTreaty { treaty_id: t1() },
            0,
        )],
    );
    assert_eq!(after.treaties[&t1()].status, TreatyStatus::Expired);
    assert_eq!(after.factions[&beta()].reputation, 0.0);
}

#[test]
fn propose_treaty_mints_a_proposed_treaty() {
    let after = resolve(base_state(), &[propose(TreatyType::NonAggression)]);
    assert_eq!(after.treaties.len(), 1);
    let (id, minted) = after.treaties.iter().next().expect("one treaty");
    assert_eq!(minted.status, TreatyStatus::Proposed);
    assert_eq!(minted.treaty_type, TreatyType::NonAggression);
    assert!(minted.parties.contains(&alpha()) && minted.parties.contains(&beta()));
    // The id is a pure function of proposer, addressee, type, tick and submission order.
    assert_eq!(id.as_str(), "treaty:alpha:beta:nonAggression:5:0");
    assert_eq!(minted.signed_tick, 5);
    assert_eq!(minted.expires_tick, 25);
}

#[test]
fn propose_treaty_is_deterministic_across_runs() {
    let a = resolve(base_state(), &[propose(TreatyType::Alliance)]);
    let b = resolve(base_state(), &[propose(TreatyType::Alliance)]);
    assert_eq!(sha256_hex(&a), sha256_hex(&b));
}

#[test]
fn break_treaty_marks_broken_and_penalises_by_weight_times_remaining_duration() {
    // penaltyBreakTreaty 0.5 * alliance weight 3.0 * 20 remaining ticks = 30.
    let before = with_treaty(TreatyType::Alliance, TreatyStatus::Active, 25);
    let after = resolve(before, &[break_t1()]);
    assert_eq!(after.treaties[&t1()].status, TreatyStatus::Broken);
    assert!((after.factions[&alpha()].reputation + 30.0).abs() < 1e-9);
    assert_eq!(after.factions[&beta()].reputation, 0.0);
}

#[test]
fn break_treaty_zero_remaining_duration_still_terminates_no_penalty() {
    let before = with_treaty(TreatyType::NonAggression, TreatyStatus::Active, 5);
    let after = resolve(before, &[break_t1()]);
    assert_eq!(after.treaties[&t1()].status, TreatyStatus::Broken);
    assert_eq!(after.factions[&alpha()].reputation, 0.0);
}

#[test]
fn declare_war_records_war_state_and_penalises_declarer() {
    let after = resolve(
        base_state(),
        &[SubmittedAction::new(
            alpha(),
            Action::DeclareWar { target: beta() },
            0,
        )],
    );
    assert!(after.at_war(&alpha(), &beta()));
    assert!(after.at_war(&beta(), &alpha()), "war is symmetric");
    assert!((after.factions[&alpha()].reputation + 15.0).abs() < 1e-9);
    assert_eq!(after.factions[&beta()].reputation, 0.0);
}

#[test]
fn redeclaring_existing_war_is_idempotent_no_second_penalty() {
    let before = base_state().with_war(alpha(), beta(), 1).expect("war");
    let rep_before = before.factions[&alpha()].reputation;
    let after = resolve(
        before,
        &[SubmittedAction::new(
            alpha(),
            Action::DeclareWar { target: beta() },
            0,
        )],
    );
    assert!(after.at_war(&alpha(), &beta()));
    assert_eq!(after.factions[&alpha()].reputation, rep_before);
}

#[test]
fn tribute_transfers_resources_from_sender_to_receiver() {
    let before = base_state();
    let a_before = before.factions[&alpha()].stockpiles.minerals;
    let b_before = before.factions[&beta()].stockpiles.minerals;
    let dues = ResourceBundle::new(0.0, 100.0, 0.0, 0.0, 0.0);
    let after = resolve(before, &[tribute(alpha(), beta(), dues, 0)]);
    assert!((after.factions[&alpha()].stockpiles.minerals - (a_before - 100.0)).abs() < 1e-9);
    assert!((after.factions[&beta()].stockpiles.minerals - (b_before + 100.0)).abs() < 1e-9);
}

#[test]
fn tribute_conserves_total_resources() {
    let before = base_state();
    let total = |s: &GameState| {
        s.factions[&alpha()].stockpiles.minerals + s.factions[&beta()].stockpiles.minerals
    };
    let total_before = total(&before);
    let dues = ResourceBundle::new(10.0, 20.0, 0.0, 5.0, 0.0);
    let after = resolve(before, &[tribute(alpha(), beta(), dues, 0)]);
    assert!(
        (total(&after) - total_before).abs() < 1e-9,
        "tribute moves, never mints or burns"
    );
}

#[test]
fn diplomacy_step_is_deterministic_and_order_insensitive() {
    let before = with_treaty(TreatyType::NonAggression, TreatyStatus::Active, 30);
    let brk = break_t1();
    let war = SubmittedAction::new(beta(), Action::DeclareWar { target: alpha() }, 0);
    let trib = tribute(
        beta(),
        alpha(),
        ResourceBundle::new(0.0, 0.0, 5.0, 0.0, 0.0),
        1,
    );
    let a = resolve(before.clone(), &[brk.clone(), war.clone(), trib.clone()]);
    let b = resolve(before, &[trib, war, brk]);
    assert_eq!(sha256_hex(&a), sha256_hex(&b));
}

#[test]
fn unrelated_tick_leaves_diplomacy_untouched() {
    let before = with_treaty(TreatyType::Alliance, TreatyStatus::Active, 30);
    let after = resolve(before.clone(), &[]);
    assert_eq!(sha256_hex(&after), sha256_hex(&before));
    assert!(!after.at_war(&alpha(), &beta()));
}
