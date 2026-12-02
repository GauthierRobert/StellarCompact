//! The tick-wide escrow ledger: the only path by which a stockpile is debited.

use std::collections::BTreeMap;

use crate::state::{FactionId, GameState, ResourceBundle};

use super::jmath;

/// Accumulates every spend and every inflow of one tick, per faction, and
/// applies them in a single settlement pass.
///
/// Affordability at validation time is a per-action snapshot: two spends can
/// each pass and still overdraw the same stockpile together. Resolution steps
/// therefore never debit a faction directly; they [`escrow`](Self::escrow) costs
/// and [`credit`](Self::credit) gains here, and the resolver settles each
/// touched faction once, after all steps:
/// `stockpile + credited - escrowed`, floored at zero per component.
///
/// Settlement sums before subtracting, so the result does not depend on the
/// order in which steps recorded their entries.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendLedger {
    pending: BTreeMap<FactionId, ResourceBundle>,
    credited: BTreeMap<FactionId, ResourceBundle>,
}

impl SpendLedger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `actor` owes `cost` this tick. Nothing touches a stockpile
    /// until [`settle`](Self::settle).
    pub fn escrow(&mut self, actor: &FactionId, cost: ResourceBundle) {
        merge(&mut self.pending, actor, cost);
    }

    /// Records an inflow `gain` for `actor` this tick.
    pub fn credit(&mut self, actor: &FactionId, gain: ResourceBundle) {
        merge(&mut self.credited, actor, gain);
    }

    /// Total inflow recorded for `actor` so far (zero if none).
    #[must_use]
    pub fn credited_to(&self, actor: &FactionId) -> ResourceBundle {
        self.credited
            .get(actor)
            .copied()
            .unwrap_or(ResourceBundle::ZERO)
    }

    /// Total spend recorded for `actor` so far (zero if none).
    #[must_use]
    pub fn accrued(&self, actor: &FactionId) -> ResourceBundle {
        self.pending
            .get(actor)
            .copied()
            .unwrap_or(ResourceBundle::ZERO)
    }

    /// True iff `available` cannot cover `actor`'s total recorded spend in every
    /// component — the collective-overdraft check a per-action snapshot cannot
    /// make.
    #[must_use]
    pub fn would_overdraw(&self, actor: &FactionId, available: ResourceBundle) -> bool {
        !available.can_afford(self.accrued(actor))
    }

    /// True iff nothing was escrowed or credited: settlement would be a no-op.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty() && self.credited.is_empty()
    }

    /// The factions with at least one escrow or credit entry, in id order.
    #[must_use]
    pub fn touched(&self) -> Vec<FactionId> {
        let mut all: Vec<FactionId> = self.pending.keys().cloned().collect();
        all.extend(
            self.credited
                .keys()
                .filter(|id| !self.pending.contains_key(*id))
                .cloned(),
        );
        all.sort();
        all
    }

    /// The post-settlement stockpile of `actor`:
    /// `stockpiles + credited - escrowed`, floored at zero per component. A
    /// stockpile never goes negative; a faction that cannot pay is handled by
    /// the production step's deficit rules, and this clamp is the final guard.
    #[must_use]
    pub fn settle(&self, actor: &FactionId, stockpiles: ResourceBundle) -> ResourceBundle {
        let net = stockpiles
            .plus(self.credited_to(actor))
            .minus(self.accrued(actor));
        jmath::floor_at_zero(net)
    }

    /// The settlement pass: every faction the ledger touched (and that exists
    /// in `state`) gets its [`settle`](Self::settle)d stockpile. The resolver
    /// runs this once, after the last step; callers driving a sub-step on its
    /// own run it after that step.
    pub fn settle_into(&self, state: &mut GameState) {
        if self.is_empty() {
            return;
        }
        for id in self.touched() {
            if let Some(faction) = state.factions.get_mut(&id) {
                let settled = self.settle(&id, faction.stockpiles);
                if !jmath::bundle_eq(settled, faction.stockpiles) {
                    faction.stockpiles = settled;
                }
            }
        }
    }
}

fn merge(map: &mut BTreeMap<FactionId, ResourceBundle>, actor: &FactionId, amount: ResourceBundle) {
    match map.get_mut(actor) {
        Some(total) => *total = total.plus(amount),
        None => {
            map.insert(actor.clone(), amount);
        }
    }
}
