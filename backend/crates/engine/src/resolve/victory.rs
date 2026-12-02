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

/// The final pass of a tick, over the fully resolved snapshot.
///
/// * With `victory.eliminationEnabled`, emits
///   [`PublicEvent::FactionEliminated`] for every faction (id order) that holds
///   no system and is not a protected vassal — every tick it remains so.
/// * With `victory.conditionEnabled` and a `RUNNING` match, evaluates the
///   active victory condition, then the hard tick limit (leader by score). If
///   there are winners, emits one [`PublicEvent::VictoryAchieved`] each and
///   moves the match to `CONCLUDED`.
pub fn evaluate(state: &mut GameState, profile: &BalanceProfile, events: &mut Vec<PublicEvent>) {
    let cfg = &profile.victory;
    let tick = state.tick;

    if cfg.elimination_enabled {
        for fid in state.factions.keys() {
            if is_eliminated(state, fid) {
                events.push(PublicEvent::FactionEliminated {
                    faction: fid.clone(),
                    tick,
                });
            }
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
    scoring::rank(state, profile)
        .into_iter()
        .next()
        .map(|leader| vec![leader.faction])
        .unwrap_or_default()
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
    state
        .factions
        .iter()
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
