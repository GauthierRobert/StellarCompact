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
///
/// # Voluntary spends are checked, movements between factions are zero-sum
///
/// The floor at zero is a guard, not a rule: a spend the floor forgives is a
/// resource created from nothing. So:
///
/// * a **voluntary** cost (construction, research, a journey, an espionage
///   operation, tribute) goes through [`try_escrow`](Self::try_escrow), which
///   refuses a cost the actor's tick-start stockpile, less everything it
///   already owes this tick, cannot cover — the action then simply does not
///   happen;
/// * a movement **between** factions (tribute, loot, a raid's haul, a market
///   fill) goes through [`transfer`](Self::transfer) /
///   [`record_transfer`](Self::record_transfer): the same amount leaves one
///   side and reaches the other, capped at what the payer still has;
/// * only **involuntary** upkeep uses the unchecked [`escrow`](Self::escrow);
///   what it cannot collect is the [`shortfall`](Self::shortfall) the deficit
///   rules (brown-out, attrition, famine) punish.
///
/// Credits never count towards what an actor can spend in the same tick: they
/// arrive at settlement.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpendLedger {
    pending: BTreeMap<FactionId, ResourceBundle>,
    credited: BTreeMap<FactionId, ResourceBundle>,
    /// The part of `pending`/`credited` that moved between two factions.
    transferred: ResourceBundle,
}

/// The tick's resource flows, summed over every faction (see
/// [`SpendLedger::flows`]). All components are non-negative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LedgerFlows {
    /// Everything credited.
    pub credited: ResourceBundle,
    /// Everything escrowed.
    pub escrowed: ResourceBundle,
    /// The part of both that moved from one faction to another.
    pub transferred: ResourceBundle,
}

impl LedgerFlows {
    /// Resources that entered the game this tick (production): credits that
    /// were not taken from another faction.
    #[must_use]
    pub fn minted(&self) -> ResourceBundle {
        self.credited.minus(self.transferred)
    }

    /// Resources that left the game this tick (costs and upkeep): escrows that
    /// were not handed to another faction.
    #[must_use]
    pub fn burned(&self) -> ResourceBundle {
        self.escrowed.minus(self.transferred)
    }
}

/// True iff every component of `b` is a finite, non-negative amount.
fn is_amount(b: ResourceBundle) -> bool {
    [b.energy, b.minerals, b.food, b.tech, b.influence]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
}

fn component_min(a: ResourceBundle, b: ResourceBundle) -> ResourceBundle {
    ResourceBundle::new(
        jmath::min(a.energy, b.energy),
        jmath::min(a.minerals, b.minerals),
        jmath::min(a.food, b.food),
        jmath::min(a.tech, b.tech),
        jmath::min(a.influence, b.influence),
    )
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

    /// What `actor` can still commit this tick: its tick-start `stockpiles`
    /// less everything already escrowed, floored at zero. Credits are not
    /// spendable until settlement.
    #[must_use]
    pub fn available(&self, actor: &FactionId, stockpiles: ResourceBundle) -> ResourceBundle {
        jmath::floor_at_zero(stockpiles.minus(self.accrued(actor)))
    }

    /// Escrows a voluntary `cost` iff it is a real amount (finite,
    /// non-negative) that [`available`](Self::available) covers in every
    /// component. Returns whether it was escrowed; on `false` nothing is
    /// recorded and the caller must not apply the action's effect.
    #[must_use = "an unaffordable cost means the action must not take effect"]
    pub fn try_escrow(
        &mut self,
        actor: &FactionId,
        stockpiles: ResourceBundle,
        cost: ResourceBundle,
    ) -> bool {
        if !is_amount(cost) || !self.available(actor, stockpiles).can_afford(cost) {
            return false;
        }
        self.escrow(actor, cost);
        true
    }

    /// Moves `amount` from `from` to `to`, capped per component at what `from`
    /// has [`available`](Self::available), and returns what actually moved. An
    /// `amount` that is not a real amount, or a transfer to oneself, moves
    /// nothing.
    pub fn transfer(
        &mut self,
        from: &FactionId,
        from_stockpiles: ResourceBundle,
        to: &FactionId,
        amount: ResourceBundle,
    ) -> ResourceBundle {
        if !is_amount(amount) || from == to {
            return ResourceBundle::ZERO;
        }
        let moved = component_min(amount, self.available(from, from_stockpiles));
        if !jmath::is_zero_bundle(moved) {
            self.record_transfer(from, to, moved);
        }
        moved
    }

    /// Moves exactly `amount` from `from` to `to`, or nothing: `false` (and no
    /// entry) when it is not a real amount, `from == to`, or `from` cannot
    /// cover all of it.
    #[must_use = "an uncovered transfer did not happen"]
    pub fn try_transfer(
        &mut self,
        from: &FactionId,
        from_stockpiles: ResourceBundle,
        to: &FactionId,
        amount: ResourceBundle,
    ) -> bool {
        if from == to
            || !is_amount(amount)
            || !self.available(from, from_stockpiles).can_afford(amount)
        {
            return false;
        }
        self.record_transfer(from, to, amount);
        true
    }

    /// Records that exactly `amount` moves from `from` to `to`. The caller has
    /// already established that `from` can cover it (see
    /// [`transfer`](Self::transfer) for the capped form).
    pub fn record_transfer(&mut self, from: &FactionId, to: &FactionId, amount: ResourceBundle) {
        self.escrow(from, amount);
        self.credit(to, amount);
        self.transferred = self.transferred.plus(amount);
    }

    /// The tick's flows summed over every faction: with them,
    /// `sum(after) = sum(before) + minted - burned + sum(shortfall)`.
    #[must_use]
    pub fn flows(&self) -> LedgerFlows {
        let sum = |map: &BTreeMap<FactionId, ResourceBundle>| {
            map.values()
                .fold(ResourceBundle::ZERO, |acc, b| acc.plus(*b))
        };
        LedgerFlows {
            credited: sum(&self.credited),
            escrowed: sum(&self.pending),
            transferred: self.transferred,
        }
    }

    /// What settlement forgives `actor`: the part of its escrowed total that
    /// `stockpiles + credited` cannot cover (zero when it pays in full). Only
    /// unpaid upkeep can leave a shortfall.
    #[must_use]
    pub fn shortfall(&self, actor: &FactionId, stockpiles: ResourceBundle) -> ResourceBundle {
        let net = stockpiles
            .plus(self.credited_to(actor))
            .minus(self.accrued(actor));
        jmath::floor_at_zero(net).minus(net)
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
