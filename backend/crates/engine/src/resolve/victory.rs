//! The events step: elimination and victory evaluation.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::{BalanceProfile, Victory, VictoryKind};
use crate::kardashev;
use crate::state::{FactionId, GameState, GameStatus, TreatyStatus, TreatyType, VictoryHold};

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

/// The factions that own at least one system.
#[must_use]
pub fn landed(state: &GameState) -> BTreeSet<FactionId> {
    state
        .systems
        .values()
        .filter_map(|s| s.owner.clone())
        .collect()
}

/// [`evaluate_tick`] for a caller without a tick-start snapshot: every
/// faction is taken to have held territory when the tick began, so a faction
/// without systems is eliminated whether or not it still has fleets.
pub fn evaluate_since(
    state: &mut GameState,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
    already_eliminated: &BTreeSet<FactionId>,
) {
    let everyone: BTreeSet<FactionId> = state.factions.keys().cloned().collect();
    evaluate_tick(state, profile, events, already_eliminated, &everyone);
}

/// The events step of one tick.
///
/// # Elimination (`victory.eliminationEnabled`)
///
/// A faction that is not a vassal and owns no system is eliminated when
///
/// * it owned a system when the tick began (`landed_before`) — it has just
///   lost its last world; its fleets are disbanded with it, so elimination
///   is terminal; or
/// * it has no fleet left either (a nomad faction that never settled, or
///   settled nowhere yet, plays on for as long as it has ships).
///
/// Each elimination emits one [`PublicEvent::FactionEliminated`]; factions in
/// `already_eliminated` are not announced again.
///
/// # Victory (`victory.conditionEnabled`, match `RUNNING`)
///
/// 1. **Last one standing.** With elimination enabled and more than one
///    faction in the match, a single faction left un-eliminated wins at once,
///    whatever the active condition.
/// 2. **The active condition**, then `victory.alternate` if the profile names
///    one (same rules, its own hold record `ALTERNATE`), with its hold timer: the factions meeting the
///    condition must keep meeting it for the condition's hold ticks
///    (`domination.holdTicks`, `diplomatic.holdTicks`, `wonder.holdTicks`,
///    `kardashev.ascensionHoldTicks`; none for the Influence target and
///    survival). The hold is tracked in `GameState::victory_holds`; starting
///    one emits [`PublicEvent::VictoryImminent`], losing the condition (or a
///    change of who holds it) resets it.
/// 3. **Economic, by lead** (when the active or the alternate condition is
///    Economic): the strict Influence leader holding at least
///    `economic.orTopMinShare` of the target for `economic.orTopForTicks`
///    consecutive ticks. The tick a lead starts or changes hands emits
///    [`PublicEvent::VictoryImminent`] for the new leader.
/// 4. **Hard tick limit**: the top-ranked surviving faction.
pub fn evaluate_tick(
    state: &mut GameState,
    profile: &BalanceProfile,
    events: &mut Vec<PublicEvent>,
    already_eliminated: &BTreeSet<FactionId>,
    landed_before: &BTreeSet<FactionId>,
) {
    let cfg = &profile.victory;
    let tick = state.tick;

    if cfg.elimination_enabled {
        let newly_out: Vec<FactionId> = state
            .factions
            .keys()
            .filter(|fid| {
                !already_eliminated.contains(*fid)
                    && !is_vassal(state, fid)
                    && scoring::systems_controlled(state, fid) == 0
                    && (landed_before.contains(*fid) || !has_fleet(state, fid))
            })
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
        let mut winners = last_standing(state, cfg);
        if winners.is_empty() {
            winners = held_condition(
                state,
                profile,
                cfg,
                cfg.active,
                VictoryHold::CONDITION,
                events,
            );
        }
        if winners.is_empty()
            && let Some(alternate) = cfg.alternate
        {
            winners = held_condition(
                state,
                profile,
                cfg,
                alternate,
                VictoryHold::ALTERNATE,
                events,
            );
        }
        if winners.is_empty()
            && (cfg.active == VictoryKind::Economic || cfg.alternate == Some(VictoryKind::Economic))
        {
            winners = influence_lead(state, cfg, events);
        }
        if winners.is_empty() {
            winners = hard_timeout(state, profile, cfg);
        }
        if !winners.is_empty() {
            for winner in winners {
                events.push(PublicEvent::VictoryAchieved { winner, tick });
            }
            state.status = GameStatus::Concluded;
            state.victory_holds.clear();
        }
    }
}

fn has_fleet(state: &GameState, fid: &FactionId) -> bool {
    state
        .fleets
        .values()
        .any(|f| f.owner == *fid && f.ships.iter().any(|s| s.count > 0))
}

/// The single faction left in a match that began with several, if any.
fn last_standing(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    if !cfg.elimination_enabled || state.factions.len() < 2 {
        return Vec::new();
    }
    let mut alive = state
        .factions
        .keys()
        .filter(|fid| !is_eliminated(state, fid));
    match (alive.next(), alive.next()) {
        (Some(only), None) => vec![only.clone()],
        _ => Vec::new(),
    }
}

/// The hold, in ticks, the profile's active victory condition must be kept
/// for before it wins (0: it wins on the tick it is met).
#[must_use]
pub fn required_hold_ticks(profile: &BalanceProfile) -> i64 {
    required_hold(profile, &profile.victory, profile.victory.active)
}

/// The hold, in ticks, the profile's alternate condition must be kept for
/// (`None`: the profile names no alternate).
#[must_use]
pub fn alternate_hold_ticks(profile: &BalanceProfile) -> Option<i64> {
    profile
        .victory
        .alternate
        .map(|kind| required_hold(profile, &profile.victory, kind))
}

/// The condition a hold record is about and the ticks it must reach to win:
/// `CONDITION` is the primary condition, `ALTERNATE` the alternate one and
/// `INFLUENCE_TOP` the economic lead (`economic.orTopForTicks`). `None` for a
/// key the profile gives no meaning to (an `ALTERNATE` record without an
/// alternate condition, an unknown key).
#[must_use]
pub fn hold_rule(profile: &BalanceProfile, hold_key: &str) -> Option<(VictoryKind, i64)> {
    let cfg = &profile.victory;
    match hold_key {
        VictoryHold::CONDITION => Some((cfg.active, required_hold(profile, cfg, cfg.active))),
        VictoryHold::ALTERNATE => cfg
            .alternate
            .map(|kind| (kind, required_hold(profile, cfg, kind))),
        VictoryHold::INFLUENCE_TOP => Some((
            VictoryKind::Economic,
            i64::from(cfg.economic.or_top_for_ticks.max(0)),
        )),
        _ => None,
    }
}

/// [`thresholds`] as they apply in a match that began with `factions`
/// factions: `systemPct` is the share that table size requires
/// ([`domination_share`]); every other threshold is the same at every size.
#[must_use]
pub fn thresholds_for(
    profile: &BalanceProfile,
    kind: VictoryKind,
    factions: usize,
) -> BTreeMap<&'static str, f64> {
    let mut thresholds = thresholds(profile, kind);
    if kind == VictoryKind::Domination {
        thresholds.insert(
            "systemPct",
            profile.victory.domination.share_for(factions),
        );
    }
    thresholds
}

/// The thresholds of the condition `kind`, by balance-config key (public
/// configuration: what a faction must reach to meet the condition). For
/// Domination this is the profile's undiscounted `systemPct`; a match's own
/// share is [`thresholds_for`].
#[must_use]
pub fn thresholds(profile: &BalanceProfile, kind: VictoryKind) -> BTreeMap<&'static str, f64> {
    let cfg = &profile.victory;
    match kind {
        VictoryKind::Domination => [("systemPct", cfg.domination.system_pct)].into(),
        VictoryKind::Economic => [
            ("influenceTarget", cfg.economic.influence_target),
            ("orTopForTicks", f64::from(cfg.economic.or_top_for_ticks)),
            ("orTopMinShare", cfg.economic.or_top_min_share),
        ]
        .into(),
        VictoryKind::Diplomatic => {
            [("allianceMajorityPct", cfg.diplomatic.alliance_majority_pct)].into()
        }
        VictoryKind::Survival => [("tickLimit", f64::from(cfg.survival.tick_limit))].into(),
        VictoryKind::Wonder => [("stages", f64::from(cfg.wonder.stages))].into(),
        VictoryKind::Ascension => [(
            "ascensionRequiredTier",
            f64::from(profile.kardashev.ascension_required_tier),
        )]
        .into(),
    }
}

/// The hold, in ticks, the condition `kind` must be kept for.
fn required_hold(profile: &BalanceProfile, cfg: &Victory, kind: VictoryKind) -> i64 {
    let ticks = match kind {
        VictoryKind::Domination => cfg.domination.hold_ticks,
        VictoryKind::Diplomatic => cfg.diplomatic.hold_ticks,
        VictoryKind::Wonder => cfg.wonder.hold_ticks,
        VictoryKind::Ascension => profile.kardashev.ascension_hold_ticks,
        VictoryKind::Economic | VictoryKind::Survival => 0,
    };
    i64::from(ticks.max(0))
}

/// The winners by the condition `kind`, once it has been held long enough.
/// Maintains the hold record `hold_key` (`CONDITION` for the primary
/// condition, `ALTERNATE` for `victory.alternate`).
fn held_condition(
    state: &mut GameState,
    profile: &BalanceProfile,
    cfg: &Victory,
    kind: VictoryKind,
    hold_key: &str,
    events: &mut Vec<PublicEvent>,
) -> Vec<FactionId> {
    let tick = state.tick;
    let qualifiers = evaluate_winners(state, profile, cfg, kind);
    if qualifiers.is_empty() {
        state.victory_holds.remove(hold_key);
        return Vec::new();
    }
    let required = required_hold(profile, cfg, kind);
    if required == 0 {
        return qualifiers;
    }
    match state.victory_holds.get(hold_key) {
        Some(hold) if hold.holders == qualifiers => {
            if tick.saturating_sub(hold.since_tick) >= required {
                qualifiers
            } else {
                Vec::new()
            }
        }
        _ => {
            for leader in &qualifiers {
                events.push(PublicEvent::VictoryImminent {
                    leader: leader.clone(),
                    tick,
                });
            }
            state.victory_holds.insert(
                hold_key.to_owned(),
                VictoryHold {
                    holders: qualifiers,
                    since_tick: tick,
                },
            );
            Vec::new()
        }
    }
}

/// The economic win by lead: the strict Influence leader, holding at least
/// `orTopMinShare` of the target, for `orTopForTicks` consecutive ticks.
/// Maintains the `INFLUENCE_TOP` hold record; a lead that starts (or changes
/// hands) is announced with [`PublicEvent::VictoryImminent`], once, like any
/// other hold — a prestige win never comes without a public warning.
fn influence_lead(
    state: &mut GameState,
    cfg: &Victory,
    events: &mut Vec<PublicEvent>,
) -> Vec<FactionId> {
    let tick = state.tick;
    let floor = cfg.economic.influence_target * cfg.economic.or_top_min_share;
    let out = out_of_the_game(state, cfg);
    let mut ranked: Vec<(&FactionId, f64)> = state
        .factions
        .iter()
        .filter(|(fid, _)| !out.contains(*fid))
        .map(|(fid, f)| (fid, f.stockpiles.influence))
        .collect();
    ranked.sort_by(|a, b| jmath::double_cmp(b.1, a.1).then_with(|| a.0.cmp(b.0)));
    let leader = match ranked.as_slice() {
        [first] if first.1 >= floor && first.1 > 0.0 => Some(first.0.clone()),
        [first, second, ..] if first.1 >= floor && first.1 > second.1 => Some(first.0.clone()),
        _ => None,
    };
    let Some(leader) = leader else {
        state.victory_holds.remove(VictoryHold::INFLUENCE_TOP);
        return Vec::new();
    };
    let required = i64::from(cfg.economic.or_top_for_ticks.max(0));
    match state.victory_holds.get(VictoryHold::INFLUENCE_TOP) {
        Some(hold) if hold.holders.first() == Some(&leader) => {
            if required > 0 && tick.saturating_sub(hold.since_tick) >= required {
                vec![leader]
            } else {
                Vec::new()
            }
        }
        _ => {
            if required > 0 {
                events.push(PublicEvent::VictoryImminent {
                    leader: leader.clone(),
                    tick,
                });
            }
            state.victory_holds.insert(
                VictoryHold::INFLUENCE_TOP.to_owned(),
                VictoryHold {
                    holders: vec![leader],
                    since_tick: tick,
                },
            );
            Vec::new()
        }
    }
}

/// True iff `fid` is out of the game: it is not a vassal, owns no system and
/// has no fleet. (A faction that loses its last system has its fleets
/// disbanded in the same tick, so "lost every world" implies this.)
#[must_use]
pub fn is_eliminated(state: &GameState, fid: &FactionId) -> bool {
    !is_vassal(state, fid) && scoring::systems_controlled(state, fid) == 0 && !has_fleet(state, fid)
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

fn evaluate_winners(
    state: &GameState,
    profile: &BalanceProfile,
    cfg: &Victory,
    kind: VictoryKind,
) -> Vec<FactionId> {
    match kind {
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

/// The share of the active systems a bloc must own to meet the Domination
/// condition in this match: `victory.domination.systemPct`, lowered by
/// `seatDiscount` for every faction beyond two the match began with (the
/// eliminated count: the table size is fixed at the start), never below
/// `minSystemPct`.
#[must_use]
pub fn domination_share(state: &GameState, profile: &BalanceProfile) -> f64 {
    profile.victory.domination.share_for(state.factions.len())
}

/// The bloc that dominates: it owns at least its required share of the
/// active systems **and more than any other bloc** (with a discounted share
/// two factions can both reach it; neither dominates while they are level).
///
/// The seat discount is for a faction on its own: an alliance bloc of two or
/// more needs the full `systemPct`, whatever the table size.
fn domination(state: &GameState, cfg: &Victory) -> Vec<FactionId> {
    let habitable = state.systems.len();
    if habitable == 0 {
        return Vec::new();
    }
    let lone_share = cfg.domination.share_for(state.factions.len());
    let mut best: Option<(f64, Vec<FactionId>)> = None;
    let mut level = false;
    for group in alliance_groups(state) {
        let held = group_systems(state, &group);
        match &best {
            Some((most, _)) if held < *most => {}
            Some((most, _)) if jmath::double_cmp(held, *most).is_eq() => level = true,
            _ => {
                best = Some((held, group));
                level = false;
            }
        }
    }
    match best {
        Some((held, group)) if !level => {
            let share = if group.len() > 1 {
                cfg.domination.system_pct
            } else {
                lone_share
            };
            if held >= share * jmath::len_to_f64(habitable) {
                group
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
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
