//! The tick-wide spend ledger: escrows and credits accumulate per faction and
//! settle once, floored at zero.

use stellar_engine::resolve::SpendLedger;
use stellar_engine::state::{FactionId, GameState, GameStatus, ResourceBundle};
use stellar_engine::testkit::resolve::{alpha, beta, faction};

const fn rb(e: f64, m: f64, f: f64, t: f64, i: f64) -> ResourceBundle {
    ResourceBundle::new(e, m, f, t, i)
}

#[test]
fn empty_ledger_settles_to_identity() {
    let ledger = SpendLedger::new();
    assert!(ledger.is_empty());
    let stock = rb(100.0, 100.0, 100.0, 100.0, 100.0);
    assert_eq!(ledger.settle(&alpha(), stock), stock);
    assert_eq!(ledger.accrued(&alpha()), ResourceBundle::ZERO);
}

#[test]
fn multiple_escrows_accumulate_and_settle_atomically() {
    let mut ledger = SpendLedger::new();
    ledger.escrow(&alpha(), rb(0.0, 30.0, 0.0, 0.0, 0.0));
    ledger.escrow(&alpha(), rb(0.0, 40.0, 0.0, 0.0, 0.0));
    ledger.escrow(&alpha(), rb(10.0, 0.0, 0.0, 0.0, 0.0));
    assert!(!ledger.is_empty());
    assert_eq!(ledger.accrued(&alpha()), rb(10.0, 70.0, 0.0, 0.0, 0.0));
    let stock = rb(100.0, 100.0, 100.0, 100.0, 100.0);
    assert_eq!(
        ledger.settle(&alpha(), stock),
        rb(90.0, 30.0, 100.0, 100.0, 100.0)
    );
}

#[test]
fn detects_collective_overdraw_that_per_action_snapshots_would_miss() {
    let mut ledger = SpendLedger::new();
    let stock = rb(0.0, 100.0, 0.0, 0.0, 0.0);
    ledger.escrow(&alpha(), rb(0.0, 60.0, 0.0, 0.0, 0.0));
    assert!(
        !ledger.would_overdraw(&alpha(), stock),
        "one spend of 60 fits in 100"
    );
    ledger.escrow(&alpha(), rb(0.0, 60.0, 0.0, 0.0, 0.0));
    assert!(
        ledger.would_overdraw(&alpha(), stock),
        "120 collectively overdraws 100"
    );
}

#[test]
fn escrow_is_per_faction() {
    let mut ledger = SpendLedger::new();
    ledger.escrow(&alpha(), rb(0.0, 50.0, 0.0, 0.0, 0.0));
    ledger.escrow(&beta(), rb(0.0, 10.0, 0.0, 0.0, 0.0));
    assert_eq!(ledger.accrued(&alpha()), rb(0.0, 50.0, 0.0, 0.0, 0.0));
    assert_eq!(ledger.accrued(&beta()), rb(0.0, 10.0, 0.0, 0.0, 0.0));
}

#[test]
fn credit_adds_inflow_and_settles_net() {
    let mut ledger = SpendLedger::new();
    ledger.credit(&alpha(), rb(0.0, 0.0, 10.0, 0.0, 0.0));
    ledger.escrow(&alpha(), rb(5.0, 0.0, 0.0, 0.0, 0.0));
    assert!(!ledger.is_empty());
    assert_eq!(ledger.credited_to(&alpha()), rb(0.0, 0.0, 10.0, 0.0, 0.0));
    let stock = rb(100.0, 100.0, 100.0, 100.0, 100.0);
    assert_eq!(
        ledger.settle(&alpha(), stock),
        rb(95.0, 100.0, 110.0, 100.0, 100.0)
    );
}

#[test]
fn settle_floors_each_component_at_zero() {
    let mut ledger = SpendLedger::new();
    let stock = rb(0.0, 5.0, 0.0, 0.0, 0.0);
    ledger.escrow(&alpha(), rb(0.0, 60.0, 0.0, 0.0, 0.0));
    assert_eq!(ledger.settle(&alpha(), stock), rb(0.0, 0.0, 0.0, 0.0, 0.0));
}

#[test]
fn touched_reports_every_credited_or_escrowed_faction() {
    let mut ledger = SpendLedger::new();
    ledger.escrow(&alpha(), rb(1.0, 0.0, 0.0, 0.0, 0.0));
    ledger.credit(&beta(), rb(0.0, 1.0, 0.0, 0.0, 0.0));
    assert_eq!(ledger.touched(), vec![alpha(), beta()]);
}

#[test]
fn settle_into_applies_every_touched_faction_and_skips_absent_ones() {
    let mut state = GameState::new(1, 0, GameStatus::Running, "p", 1)
        .with_faction(faction(alpha()))
        .with_faction(faction(beta()));
    let mut ledger = SpendLedger::new();
    ledger.escrow(&alpha(), rb(100.0, 0.0, 0.0, 0.0, 0.0));
    ledger.credit(&beta(), rb(0.0, 7.0, 0.0, 0.0, 0.0));
    ledger.credit(&FactionId::new("ghost"), rb(1.0, 1.0, 1.0, 1.0, 1.0));
    ledger.settle_into(&mut state);
    assert_eq!(state.factions[&alpha()].stockpiles.energy, 900.0);
    assert_eq!(state.factions[&beta()].stockpiles.minerals, 1007.0);
    assert_eq!(state.factions.len(), 2);
}
