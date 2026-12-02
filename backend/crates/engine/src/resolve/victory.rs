//! The events step: elimination and victory evaluation.

use std::collections::BTreeSet;

use crate::config::{BalanceProfile, Victory, VictoryKind};
use crate::kardashev;
use crate::state::{FactionId, GameState, GameStatus, TreatyStatus, TreatyType};

use super::event::PublicEvent;
use super::influence::active_monuments;
use super::jmath;
use super::scoring;

/// Namespace for the victory functions (`VictoryEvaluation::evaluate`, ...).
#[derive(Debug, Clone, Copy)]
pub struct VictoryEvaluation;

impl VictoryEvaluation {
    /// See [`evaluate`].
    pub fn evaluate(
        state: &mut GameState,
        profile: &BalanceProfile,
        events: &mut Vec<PublicEvent>,
    ) {
        evaluate(state, profile, events);
    }

    /// See [`is_eliminated`].
    #[must_use]
    pub fn is_eliminated(state: &GameState, fid: &FactionId) -> bool {
        is_eliminated(state, fid)
    }

    /// See [`is_vassal`].
    #[must_use]
    pub fn is_vassal(state: &GameState, fid: &FactionId) -> bool {
        is_vassal(state, fid)
    }

    /// See [`alliance_groups`].
    #[must_use]
    pub fn alliance_groups(state: &GameState) -> Vec<Vec<FactionId>> {
        alliance_groups(state)
    }
}

/// The final pass of a tick, over the fully resolved snapshot, for a caller
/// that does not know who was already eliminated: emits
/// [`PublicEvent::FactionEliminated`] for *every* eliminated faction.
///
/// The resolver does not use this form — it would repeat the event on every
/// tick a faction stays eliminated. It calls [`evaluate_since`] with the set
/// eliminated when the tick began, so the event marks the tick of elimination
/// and nothing else. Victory evaluation is identical in both.
pub fn evaluate(state: &mut GameState, profile: &BalanceProfile, events: &mut Vec<PublicEvent>) {
    evaluate_since(state, profile, events, &BTreeSet::new());
}

/// The factions [`is_eliminated`] holds for, in id order (empty when
/// `victory.eliminationEnabled` is off). The resolver takes this at the start
/// of a tick and hands it to [`evaluate_since`] at the end.
#[must_use]
pub fn eliminated(state: &GameState, profile: &BalanceProfile) -> BTreeSet<FactionId> {
    if !profile.victory.elimination_enabled {
        return BTreeSet::new();
    }
    state
        .factions
        .keys()
        .filter(|fid| is_eliminated(state, fid))
        .cloned()
        .collect()
}

/// The final pass of a tick, over the fully resolved snapshot.
///
/// * With `victory.eliminationEnabled`, emits
///   [`PublicEvent::FactionEliminated`] for every faction (id order) that holds
///   no system, is not a protected vassal, and is not in
///   `already_eliminated` — i.e. exactly once, on the tick it is eliminated.
///   Its fleets are disbanded on that tick: with no system and no fleet it can
///   never hold a system again, so elimination is terminal and the event is
///   emitted once per faction per match. (A faction that begins a match with
///   fleets but no system is in `already_eliminated` from the first tick and is
///   left alone: only the transition disbands.)
/// * With `victory.conditionEnabled` and a `RUNNING` match, evaluates the
///   active victory condition, then the hard tick limit (leader by score). If
///   there are winners, emits one [`PublicEvent::VictoryAchieved`] each and
///   moves the match to `CONCLUDED` — so the event, too, is emitted once: a
///   concluded match is never evaluated again.
///
/// An eliminated faction cannot win on points: the economic target and the
/// hard-limit leader are taken among the factions still in the game (when
/// elimination is enabled and at least one survives).
pub fn evaluate_since(
    state: &mut GameState,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
    already_eliminated: &BTreeSet<FactionId>,
) {
    let cfg = &profile.victory;
    let tick = state.tick;

    if cfg.elimination_enabled {
        let newly_out: Vec<FactionId> = state
            .factions
            .keys()
            .filter(|fid| is_eliminated(state, fid) && !already_eliminated.contains(*fid))
            .cloned()
            .collect();
        for faction in newly_out {
            // Elimination is terminal: the faction's fleets go with it, so it
            // has nothing left to colonise or conquer its way back in with.
            state.fleets.retain(|_, fleet| fleet.owner != faction);
            events.push(PublicEvent::FactionEliminated { faction, tick });
        }
    }

    if cfg.condition_enabled && state.status == GameStatus::Running {
        let mut winners = evaluate_winners(state, profile, cfg);
        if winners.is_empty() {
            winners = hard_timeout(state, profile, cfg);
        }
        if !winners.is_empty() {
            for winner in winners {
                events.push(PublicEvent::VictoryAchieved { winner, tick });
            }
            state.status = GameStatus::Concluded;
        }
    }
}

/// True iff `fid` holds no system and is not the protected (non-first) party of
/// an active vassalage.
#[must_use]
pub fn is_eliminated(state: &GameState, fid: &FactionId) -> bool {
    !is_vassal(state, fid) && scoring::systems_controlled(state, fid) == 0
}

/// True iff `fid` is a vassal: any party but the first (the overlord) of an
/// active vassalage treaty.
#[must_use]
pub fn is_vassal(state: &GameState, fid: &FactionId) -> bool {
    state
        .treaties
        .values()
        .filter(|t| t.treaty_type == TreatyType::Vassalage && t.status == TreatyStatus::Active)
        .any(|t| t.parties.iter().skip(1).any(|p| p == fid))
}

fn evaluate_winners(state: &GameState, profile: &BalanceProfile, cfg: &Victory) -> Vec<FactionId> {
    match cfg.active {
        VictoryKind::Domination => domination(state, cfg),
        VictoryKind::Economic => economic(state, cfg),
        VictoryKind::Diplomatic => diplomatic(state, cfg),
        VictoryKind::Survival => survival(state, profile, cfg),
        VictoryKind::Wonder => wonder(state, cfg),
        VictoryKind::Ascension => ascension(state, profile),
    }
}

fn ascension(state: &GameState, profile: &BalanceProfile) -> Vec<FactionId> {
    let required = profile.kardashev.ascension_required_tier;
    state
        .factions
        .keys()
        .find(|fid| kardashev::tier(state, fid, profile) >= required)
        .map(|fid| vec![fid.clone()])
        .unwrap_or_default()
}

fn hard_timeout(state: &GameState, profile: &BalanceProfile, cfg: &Victory) -> Vec<FactionId> {
    let limit = cfg.hard_tick_limit;
    if limit <= 0 || state.tick < i64::from(limit) {
        return Vec::new();
    }
    let out = out_of_the_game(state, cfg);
    scoring::rank(state, profile)
        .into_iter()
        .find(|ranked| !out.contains(&ranked.faction))
        .map(|leader| vec![leader.faction])
        .unwrap_or_default()
}

/// The factions that cannot win on points: the eliminated ones, when
/// elimination is enabled — unless that is everyone (then nobody is excluded
/// and the plain leader stands).
fn out_of_the_game(state: &GameState, cfg: &Victory) -> BTreeSet<FactionId> {
    if !cfg.elimination_enabled {
        return BTreeSet::new();
    }
    let out: BTreeSet<FactionId> = state
        .factions
        .keys()
        .filter(|fid| is_eliminated(state, fid))
        .cloned()
        .collect();
    if out.len() == state.factions.len() {
        BTreeSet::new()
    } else {
        out
    }
}

fn group_systems(state: &GameState, group: &[FactionId]) -> f64 {
    let controlled: usize = group
        .iter()
        .map(|member| scoring::systems_controlled(state, member))
        .sum();
    jmath::len_to_f64(controlled)
}

fn domination(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    let habitable = state.systems.len();
    if habitable == 0 {
        return Vec::new();
    }
    let required = cfg.domination.system_pct * jmath::len_to_f64(habitable);
    alliance_groups(state)
        .into_iter()
        .find(|group| group_systems(state, group) >= required)
        .unwrap_or_default()
}

fn economic(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    let target = cfg.economic.influence_target;
    if target <= 0.0 {
        return Vec::new();
    }
    let out = out_of_the_game(state, cfg);
    state
        .factions
        .iter()
        .filter(|(fid, _)| !out.contains(*fid))
        .find(|(_, f)| f.stockpiles.influence >= target)
        .map(|(fid, _)| vec![fid.clone()])
        .unwrap_or_default()
}

fn diplomatic(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    let habitable = state.systems.len();
    if habitable == 0 {
        return Vec::new();
    }
    let required = cfg.diplomatic.alliance_majority_pct * jmath::len_to_f64(habitable);
    alliance_groups(state)
        .into_iter()
        .filter(|group| group.len() >= 2)
        .find(|group| group_systems(state, group) >= required)
        .unwrap_or_default()
}

fn survival(state: &GameState, profile: &BalanceProfile, cfg: &Victory) -> Vec<FactionId> {
    let with_capital: Vec<FactionId> = state
        .factions
        .keys()
        .filter(|fid| scoring::systems_controlled(state, fid) > 0)
        .cloned()
        .collect();
    if with_capital.len() == 1 {
        return with_capital;
    }
    if state.tick >= i64::from(cfg.survival.tick_limit) && !with_capital.is_empty() {
        let leader = scoring::rank(state, profile)
            .into_iter()
            .map(|fs| fs.faction)
            .find(|faction| with_capital.contains(faction))
            .unwrap_or_else(|| with_capital[0].clone());
        return vec![leader];
    }
    Vec::new()
}

fn wonder(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    let stages = cfg.wonder.stages;
    if stages <= 0 {
        return Vec::new();
    }
    let stages = usize::try_from(stages).unwrap_or(usize::MAX);
    state
        .factions
        .keys()
        .find(|fid| active_monuments(state, fid) >= stages)
        .map(|fid| vec![fid.clone()])
        .unwrap_or_default()
}

/// The factions partitioned into alliance blocs: the connected components of
/// the active-alliance graph. Each bloc is sorted by faction id and blocs are
/// ordered by their lowest member; an unallied faction is a bloc of one.
#[must_use]
pub fn alliance_groups(state: &GameState) -> Vec<Vec<FactionId>> {
    let mut assigned: BTreeSet<FactionId> = BTreeSet::new();
    let mut groups = Vec::new();
    for seed in state.factions.keys() {
        if assigned.contains(seed) {
            continue;
        }
        let mut group: BTreeSet<FactionId> = BTreeSet::new();
        let mut frontier = vec![seed.clone()];
        group.insert(seed.clone());
        while let Some(current) = frontier.pop() {
            for treaty in state.treaties.values().filter(|t| {
                t.treaty_type == TreatyType::Alliance
                    && t.status == TreatyStatus::Active
                    && t.involves(&current)
            }) {
                for party in treaty.parties.iter().filter(|p| **p != current) {
                    if group.insert(party.clone()) {
                        frontier.push(party.clone());
                    }
                }
            }
        }
        assigned.extend(group.iter().cloned());
        groups.push(group.into_iter().collect());
    }
    groups
}
