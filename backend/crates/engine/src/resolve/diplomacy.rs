//! The diplomatic-state step: treaty lifecycle, war declarations and tribute.

use std::borrow::Borrow;
use std::collections::BTreeMap;

use crate::action::Action;
use crate::config::BalanceProfile;
use crate::state::{
    FactionId, GameState, ResourceBundle, Treaty, TreatyId, TreatyStatus, TreatyType, marks,
};

use super::SubmittedAction;
use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;
use super::victory;

/// Resolves the ordered diplomatic-state slice; any other action is skipped.
///
/// * `ProposeTreaty` records a `PROPOSED` treaty under a minted id
///   (`treaty:<from>:<to>:<type>:<tick>:<submissionOrder>`) — unless a
///   proposed or active treaty of that type between the two already exists, or
///   the proposal is to oneself or an unknown faction: then nothing happens,
///   which also bounds the ledger at one treaty per pair and type.
/// * `AcceptTreaty` activates a proposed treaty and emits `TreatySigned` (plus
///   `AllianceFormed` for an alliance); a Ceasefire, Non-Aggression pact or
///   Alliance also ends the war between its parties. `DeclineTreaty` expires it.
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
/// Before the slice, the treaty ledger is swept (see [`sweep_treaties`]): an
/// `ACTIVE` treaty that reaches its expiry unbroken earns every signatory
/// `diplomacy.reputation.gainHonourTreaty`. Then wars nobody has fought for
/// `war.whitePeaceQuietTicks`, and wars whose exhaustion has reached
/// `war.exhaustionPeaceThreshold`, end in a white peace (see [`white_peace`]).
pub fn resolve(
    state: &mut GameState,
    slice: &[impl Borrow<SubmittedAction>],
    tick: i64,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    expire_treaties(state, tick, profile.diplomacy.reputation.gain_honour_treaty);
    white_peace(state, tick, profile, events);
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
    // A signed peace is what ends a war: every treaty that forbids hostility
    // between its parties (Ceasefire, Non-Aggression, Alliance — the ones
    // the validator answers `TREATY_FORBIDS` for) takes them out of the war
    // they were in (a later `DeclareWar` starts a new one, once the treaty is
    // broken or has lapsed). A war cannot outlive the peace signed over it.
    if treaty.treaty_type.forbids_hostility() {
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
    expire_treaties(state, tick, 0.0);
}

/// [`sweep_treaties`], awarding `honour_gain` reputation to every signatory
/// of an `ACTIVE` treaty that lapses: it was kept, unbroken, to its natural
/// expiry. A proposal that lapses unanswered earns nothing.
fn expire_treaties(state: &mut GameState, tick: i64, honour_gain: f64) {
    state
        .treaties
        .retain(|_, treaty| !matches!(treaty.status, TreatyStatus::Expired | TreatyStatus::Broken));
    let mut honoured: Vec<FactionId> = Vec::new();
    for treaty in state.treaties.values_mut() {
        if treaty.expires_tick < tick {
            if treaty.status == TreatyStatus::Active {
                honoured.extend(treaty.parties.iter().cloned());
            }
            treaty.status = TreatyStatus::Expired;
        }
    }
    if honour_gain > 0.0 {
        for party in &honoured {
            adjust_reputation(state, party, honour_gain);
        }
    }
}

/// White peace. In war order (by pair):
///
/// * a war one of whose parties is out of the game is left as it is (there
///   is nobody to make peace with);
/// * a **quiet** war (`war.whitePeaceQuietTicks`, 0: off) — no battle and no
///   raid between its parties for that many ticks, counted from the
///   declaration or the last such act, see [`marks::war`] — ends;
/// * an **exhausted** war (`war.exhaustionPeaceThreshold`, 0: off) — the
///   ships its two sides have lost to each other, times
///   `combat.warExhaustionPerLoss`, have reached the threshold, see
///   [`marks::exhaustion`] — ends, however hard it is still being fought.
///
/// Ending: the war is removed, an open Ceasefire proposal between the two
/// lapses, and — unless an active Ceasefire already binds them — an `ACTIVE`
/// Ceasefire of `war.whitePeaceCeasefireTicks` ticks is recorded
/// (`treaty:<a>:<b>:ceasefire:<tick>:peace`) and announced with
/// `TreatySigned`.
///
/// Marks of wars that are over are dropped.
pub fn white_peace(
    state: &mut GameState,
    tick: i64,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
) {
    let quiet = i64::from(profile.war.white_peace_quiet_ticks);
    let threshold = f64::from(profile.war.exhaustion_peace_threshold);
    if quiet > 0 || threshold > 0.0 {
        let wars: Vec<(FactionId, FactionId, i64)> = state
            .wars
            .iter()
            .map(|war| (war.a().clone(), war.b().clone(), war.since_tick()))
            .collect();
        for (a, b, since) in wars {
            if victory::is_eliminated(state, &a) || victory::is_eliminated(state, &b) {
                continue;
            }
            let last = state
                .marks
                .get(&marks::war(&a, &b))
                .copied()
                .map_or(since, |fought| fought.max(since));
            let is_quiet = quiet > 0 && tick.saturating_sub(last) >= quiet;
            let lost = state
                .marks
                .get(&marks::exhaustion(&a, &b))
                .copied()
                .unwrap_or(0);
            let is_exhausted = threshold > 0.0
                && jmath::long_to_f64(lost) * profile.combat.war_exhaustion_per_loss >= threshold;
            if !is_quiet && !is_exhausted {
                continue;
            }
            state.wars.retain(|war| !war.is_between(&a, &b));
            let mut bound = false;
            for treaty in state.treaties.values_mut().filter(|t| {
                t.treaty_type == TreatyType::Ceasefire && t.involves(&a) && t.involves(&b)
            }) {
                match treaty.status {
                    TreatyStatus::Active => bound = true,
                    TreatyStatus::Proposed => treaty.status = TreatyStatus::Expired,
                    TreatyStatus::Expired | TreatyStatus::Broken => {}
                }
            }
            let lasts = i64::from(profile.war.white_peace_ceasefire_ticks);
            if bound || lasts <= 0 {
                continue;
            }
            let parties = vec![a.clone(), b.clone()];
            state.put_treaty(Treaty {
                id: TreatyId::new(format!(
                    "treaty:{a}:{b}:{}:{tick}:peace",
                    TreatyType::Ceasefire.config_key()
                )),
                treaty_type: TreatyType::Ceasefire,
                parties: parties.clone(),
                terms: BTreeMap::new(),
                signed_tick: tick,
                expires_tick: tick.saturating_add(lasts),
                status: TreatyStatus::Active,
            });
            events.push(PublicEvent::TreatySigned {
                signatories: parties,
                tick,
            });
        }
    }
    let live: std::collections::BTreeSet<String> = state
        .wars
        .iter()
        .flat_map(|war| {
            [
                marks::war(war.a(), war.b()),
                marks::exhaustion(war.a(), war.b()),
            ]
        })
        .collect();
    state.marks.retain(|key, _| {
        !(key.starts_with("war:") || key.starts_with("exhaustion:")) || live.contains(key)
    });
}

/// Records that `x` and `y`, at war, lost `ships` ships to each other in a
/// battle: their war's exhaustion grows (see [`white_peace`]). A no-op for a
/// pair not at war, for no losses, or with `war.exhaustionPeaceThreshold`
/// off.
pub fn note_losses(
    state: &mut GameState,
    x: &FactionId,
    y: &FactionId,
    ships: i64,
    profile: &BalanceProfile,
) {
    if profile.war.exhaustion_peace_threshold > 0 && ships > 0 && x != y && state.at_war(x, y) {
        let lost = state.marks.entry(marks::exhaustion(x, y)).or_insert(0);
        *lost = lost.saturating_add(ships);
    }
}

/// Records that `x` and `y`, at war, fought on `tick` (a battle or a raid):
/// the clock of their white peace starts again. A no-op for a pair not at
/// war, or with white peace off.
pub fn note_hostility(
    state: &mut GameState,
    x: &FactionId,
    y: &FactionId,
    tick: i64,
    profile: &BalanceProfile,
) {
    if profile.war.white_peace_quiet_ticks > 0 && x != y && state.at_war(x, y) {
        state.marks.insert(marks::war(x, y), tick);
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
