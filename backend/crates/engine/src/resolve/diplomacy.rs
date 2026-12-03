//! The diplomatic-state step: treaty lifecycle, war declarations and tribute.

use std::borrow::Borrow;
use std::collections::BTreeMap;

use crate::action::Action;
use crate::config::BalanceProfile;
use crate::state::{
    FactionId, GameState, ResourceBundle, Treaty, TreatyId, TreatyStatus, TreatyType,
};

use super::SubmittedAction;
use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;

/// Resolves the ordered diplomatic-state slice; any other action is skipped.
///
/// * `ProposeTreaty` records a `PROPOSED` treaty under a minted id
///   (`treaty:<from>:<to>:<type>:<tick>:<submissionOrder>`) — unless a
///   proposed or active treaty of that type between the two already exists, or
///   the proposal is to oneself or an unknown faction: then nothing happens,
///   which also bounds the ledger at one treaty per pair and type.
/// * `AcceptTreaty` activates a proposed treaty and emits `TreatySigned` (plus
///   `AllianceFormed` for an alliance); `DeclineTreaty` expires it.
/// * `BreakTreaty` marks an active treaty broken, costs the breaker reputation
///   (`penaltyBreakTreaty * enforcement weight * ticks remaining`) and emits
///   `TreatyBroken`.
/// * `DeclareWar` records the war, costs the declarer the unprovoked-war
///   penalty and emits `WarDeclared`; declaring an existing war does nothing.
/// * `Tribute` moves the resources from the actor to the recipient through the
///   ledger, all or nothing: a tribute the actor cannot cover in full this
///   tick (or that is not a real amount, or names an unknown recipient) does
///   not happen.
///
/// Before the slice, the treaty ledger is swept (see [`sweep_treaties`]).
pub fn resolve(
    state: &mut GameState,
    slice: &[impl Borrow<SubmittedAction>],
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    sweep_treaties(state, tick);
    for sa in slice {
        let sa = sa.borrow();
        let actor = &sa.actor;
        // Exhaustive on purpose: no wildcard arm.
        match &sa.action {
            Action::ProposeTreaty {
                to,
                treaty_type,
                terms,
                duration,
            } => propose_treaty(
                state,
                actor,
                to,
                *treaty_type,
                terms,
                *duration,
                tick,
                sa.submission_order,
            ),
            Action::AcceptTreaty { treaty_id } => accept_treaty(state, treaty_id, tick, events),
            Action::DeclineTreaty { treaty_id } => decline_treaty(state, treaty_id),
            Action::BreakTreaty { treaty_id } => {
                break_treaty(state, actor, treaty_id, tick, profile, events);
            }
            Action::DeclareWar { target } => {
                declare_war(state, actor, target, tick, profile, events)
            }
            Action::Tribute { to, resources } => tribute(state, actor, to, *resources, ledger),
            Action::Explore { .. }
            | Action::Colonize { .. }
            | Action::Build { .. }
            | Action::Research { .. }
            | Action::Terraform { .. }
            | Action::BuildFleet { .. }
            | Action::MoveFleet { .. }
            | Action::EstablishRoute { .. }
            | Action::SendMessage { .. }
            | Action::ProposeTrade { .. }
            | Action::AcceptTrade { .. }
            | Action::DeclineTrade { .. }
            | Action::WithdrawTrade { .. }
            | Action::DemandTribute { .. }
            | Action::Attack { .. }
            | Action::Blockade { .. }
            | Action::Raid { .. }
            | Action::Espionage { .. }
            | Action::PlaceOrder { .. }
            | Action::Hold {}
            | Action::Unknown { .. } => {}
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the proposal's fields plus the minting inputs"
)]
fn propose_treaty(
    state: &mut GameState,
    actor: &FactionId,
    to: &FactionId,
    treaty_type: TreatyType,
    terms: &BTreeMap<String, String>,
    duration: Option<i32>,
    tick: i64,
    submission_order: u32,
) {
    if actor == to || !state.factions.contains_key(actor) || !state.factions.contains_key(to) {
        return;
    }
    let exists = state.treaties.values().any(|t| {
        t.treaty_type == treaty_type
            && matches!(t.status, TreatyStatus::Proposed | TreatyStatus::Active)
            && t.parties.len() == 2
            && t.parties.contains(actor)
            && t.parties.contains(to)
    });
    if exists {
        return;
    }
    let id = TreatyId::new(format!(
        "treaty:{actor}:{to}:{}:{tick}:{submission_order}",
        treaty_type.config_key()
    ));
    let expires_tick = duration.map_or(i64::MAX, |d| tick.wrapping_add(i64::from(d)));
    state.put_treaty(Treaty {
        id,
        treaty_type,
        parties: vec![actor.clone(), to.clone()],
        terms: terms.clone(),
        signed_tick: tick,
        expires_tick,
        status: TreatyStatus::Proposed,
    });
}

fn accept_treaty(
    state: &mut GameState,
    treaty_id: &TreatyId,
    tick: i64,
    events: &mut Vec<PublicEvent>,
) {
    let Some(treaty) = state.treaties.get(treaty_id) else {
        return;
    };
    if treaty.status != TreatyStatus::Proposed {
        return;
    }
    // A second treaty of the same type between the same parties would stack
    // its benefits (and announce the same alliance twice): the first stands.
    let duplicate = state.treaties.values().any(|other| {
        other.id != *treaty_id
            && other.status == TreatyStatus::Active
            && other.treaty_type == treaty.treaty_type
            && other.parties.len() == treaty.parties.len()
            && other.parties.iter().all(|p| treaty.parties.contains(p))
    });
    let Some(treaty) = state.treaties.get_mut(treaty_id) else {
        return;
    };
    if duplicate {
        treaty.status = TreatyStatus::Expired;
        return;
    }
    events.push(PublicEvent::TreatySigned {
        signatories: treaty.parties.clone(),
        tick,
    });
    if treaty.treaty_type == TreatyType::Alliance {
        events.push(PublicEvent::AllianceFormed {
            signatories: treaty.parties.clone(),
            tick,
        });
    }
    treaty.status = TreatyStatus::Active;
    // A signed ceasefire is what ends a war: the parties stop being at war
    // with each other (a later `DeclareWar` starts a new one, once the
    // ceasefire is broken or has lapsed).
    if treaty.treaty_type == TreatyType::Ceasefire {
        let parties = treaty.parties.clone();
        state
            .wars
            .retain(|war| !(parties.contains(war.a()) && parties.contains(war.b())));
    }
}

fn decline_treaty(state: &mut GameState, treaty_id: &TreatyId) {
    if let Some(treaty) = state.treaties.get_mut(treaty_id)
        && treaty.status == TreatyStatus::Proposed
    {
        treaty.status = TreatyStatus::Expired;
    }
}

fn break_treaty(
    state: &mut GameState,
    actor: &FactionId,
    treaty_id: &TreatyId,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    let Some(treaty) = state.treaties.get_mut(treaty_id) else {
        return;
    };
    if treaty.status != TreatyStatus::Active {
        return;
    }
    treaty.status = TreatyStatus::Broken;
    let weight = profile
        .diplomacy
        .treaty_enforcement
        .get(treaty.treaty_type.config_key())
        .copied()
        .unwrap_or(1.0);
    let mut remaining = treaty.expires_tick.wrapping_sub(tick).max(0);
    let cap = i64::from(profile.diplomacy.reputation.break_penalty_max_ticks);
    if cap > 0 {
        remaining = remaining.min(cap);
    }
    let penalty =
        profile.diplomacy.reputation.penalty_break_treaty * weight * jmath::long_to_f64(remaining);
    let signatories = treaty.parties.clone();
    adjust_reputation(state, actor, -penalty);
    events.push(PublicEvent::TreatyBroken { signatories, tick });
}

fn declare_war(
    state: &mut GameState,
    actor: &FactionId,
    target: &FactionId,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    if state.at_war(actor, target) {
        return;
    }
    // A self-declaration or a negative tick cannot form a war; nothing happens.
    if state
        .declare_war(actor.clone(), target.clone(), tick)
        .is_err()
    {
        return;
    }
    let penalty = profile.diplomacy.reputation.penalty_unprovoked_war;
    adjust_reputation(state, actor, -penalty);
    events.push(PublicEvent::WarDeclared {
        declarer: actor.clone(),
        target: target.clone(),
        tick,
    });
}

fn tribute(
    state: &GameState,
    actor: &FactionId,
    to: &FactionId,
    resources: ResourceBundle,
    ledger: &mut SpendLedger,
) {
    let Some(giver) = state.factions.get(actor) else {
        return;
    };
    if actor == to || !state.factions.contains_key(to) {
        return;
    }
    // All or nothing, against what the giver still has this tick: two
    // tributes cannot hand over the same resources twice.
    let _paid = ledger.try_transfer(actor, giver.stockpiles, to, resources);
}

/// The start-of-tick sweep that keeps the treaty ledger bounded and current,
/// in treaty-id order:
///
/// * a treaty that was already terminal (`EXPIRED`, `BROKEN`) when the tick
///   began is dropped — it stayed visible for the one tick after it ended;
/// * a `PROPOSED` or `ACTIVE` treaty whose `expiresTick` has passed
///   becomes `EXPIRED` (and is dropped by the next tick's sweep).
pub fn sweep_treaties(state: &mut GameState, tick: i64) {
    state
        .treaties
        .retain(|_, treaty| !matches!(treaty.status, TreatyStatus::Expired | TreatyStatus::Broken));
    for treaty in state.treaties.values_mut() {
        if treaty.expires_tick < tick {
            treaty.status = TreatyStatus::Expired;
        }
    }
}

fn adjust_reputation(state: &mut GameState, id: &FactionId, delta: f64) {
    if delta == 0.0 {
        return;
    }
    if let Some(faction) = state.factions.get_mut(id) {
        faction.reputation += delta;
    }
}
