//! The movement step: launching fleets onto lane paths, advancing fleets under
//! way, and detecting interception on contested lanes.

use crate::compat::java_str_cmp;
use crate::config::BalanceProfile;
use crate::map::LaneNetwork;
use crate::rng::SaltDomain;
use crate::state::{FactionId, Fleet, FleetId, GameState, ResourceBundle, SystemId};

use super::jmath;
use super::ledger::SpendLedger;

/// A forced engagement that interception triggered during movement, handed to
/// the combat step of the same tick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBattle {
    /// Stable per-battle RNG key: a pure function of the two fleets, the lane,
    /// the match seed and the tick.
    pub battle_id: i64,
    /// The lower (by id) endpoint of the contested lane.
    pub contested_lane_a: SystemId,
    /// The higher endpoint of the contested lane.
    pub contested_lane_b: SystemId,
    /// The fleet that was traversing the lane (the attacker of record).
    pub moving_fleet: FleetId,
    /// The moving fleet's owner.
    pub moving_owner: FactionId,
    /// The stationary hostile fleet holding an endpoint (the defender).
    pub interceptor: FleetId,
    /// The interceptor's owner, at war with the moving fleet's owner.
    pub interceptor_owner: FactionId,
}

/// Launches a stationary fleet onto `path` (a chain of lanes starting at its
/// current system): the fleet becomes en route on the first lane and the whole
/// journey's Energy cost is escrowed.
///
/// A no-op when there is no lane graph, the fleet is missing, not the actor's,
/// already under way or unlocated, any hop of the path is not a lane, or the
/// actor can no longer cover the journey's Energy this tick.
pub fn launch(
    state: &mut GameState,
    actor: &FactionId,
    fleet_id: &FleetId,
    path: &[SystemId],
    network: &LaneNetwork,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
) {
    if network.is_empty() {
        return;
    }
    let stockpiles = state
        .factions
        .get(actor)
        .map_or(ResourceBundle::ZERO, |f| f.stockpiles);
    let Some(fleet) = state.fleets.get_mut(fleet_id) else {
        return;
    };
    if fleet.owner != *actor || fleet.en_route() {
        return;
    }
    let Some(origin) = fleet.location.clone() else {
        return;
    };
    let Some(total) = network.path_ticks(&origin, path) else {
        return;
    };
    let Some(first_lane) = path
        .first()
        .and_then(|first| network.length_ticks(&origin, first))
    else {
        return;
    };

    let cost_per_tick = profile.movement.energy_cost_per_lane_tick;
    if cost_per_tick > 0.0
        && !ledger.try_escrow(
            actor,
            stockpiles,
            ResourceBundle::new(
                jmath::long_to_f64(total) * cost_per_tick,
                0.0,
                0.0,
                0.0,
                0.0,
            ),
        )
    {
        return;
    }
    fleet.location = Some(origin);
    fleet.enroute_path = Some(path.to_vec());
    fleet.eta_ticks = Some(first_lane);
}

/// Advances every fleet that was under way at the start of the sweep by one
/// tick, in fleet-id order, and returns the interceptions detected.
///
/// A fleet whose lane ETA reaches zero arrives at the lane's target and either
/// starts the next lane of its path or parks. With interception enabled, a
/// moving fleet whose current lane has a stationary fleet of a faction it is at
/// war with on either endpoint triggers one [`PendingBattle`] (against the
/// first such fleet in id order) before it moves.
pub fn advance(
    state: &mut GameState,
    network: &LaneNetwork,
    profile: &BalanceProfile,
) -> Vec<PendingBattle> {
    let mut battles = Vec::new();
    if network.is_empty() {
        return battles;
    }
    let interception_on = profile.movement.interception_enabled;
    let en_route: Vec<FleetId> = state
        .fleets
        .iter()
        .filter(|(_, fleet)| fleet.en_route())
        .map(|(id, _)| id.clone())
        .collect();

    for fid in &en_route {
        let Some(fleet) = state.fleets.get(fid) else {
            continue;
        };
        let (Some(eta), Some(origin), Some(target)) = (
            fleet.eta_ticks,
            fleet.location.clone(),
            fleet.enroute_path.as_ref().and_then(|p| p.first().cloned()),
        ) else {
            continue;
        };
        if interception_on && let Some(battle) = detect_interception(state, fleet, &origin, &target)
        {
            battles.push(battle);
        }
        if let Some(fleet) = state.fleets.get_mut(fid) {
            step_one_tick(fleet, eta, target, network);
        }
    }
    battles
}

fn step_one_tick(fleet: &mut Fleet, eta: i32, target: SystemId, network: &LaneNetwork) {
    let eta = eta.wrapping_sub(1);
    if eta > 0 {
        fleet.eta_ticks = Some(eta);
        return;
    }
    // The lane is done: the fleet is at its target.
    let mut remaining = fleet.enroute_path.take().unwrap_or_default();
    if !remaining.is_empty() {
        remaining.remove(0);
    }
    let next_lane = remaining
        .first()
        .and_then(|next| network.length_ticks(&target, next))
        .filter(|ticks| *ticks > 0);
    fleet.location = Some(target);
    match next_lane {
        Some(ticks) => {
            fleet.enroute_path = Some(remaining);
            fleet.eta_ticks = Some(ticks);
        }
        None => {
            fleet.enroute_path = None;
            fleet.eta_ticks = None;
        }
    }
}

fn detect_interception(
    state: &GameState,
    mover: &Fleet,
    origin: &SystemId,
    target: &SystemId,
) -> Option<PendingBattle> {
    let mover_owner = &mover.owner;
    for candidate in state.fleets.values() {
        if candidate.en_route() || candidate.owner == *mover_owner {
            continue;
        }
        if !state.at_war(mover_owner, &candidate.owner) {
            continue;
        }
        let Some(at) = candidate.location.as_ref() else {
            continue;
        };
        if at == origin || at == target {
            let (lane_a, lane_b) = if java_str_cmp(origin.as_str(), target.as_str()).is_le() {
                (origin, target)
            } else {
                (target, origin)
            };
            let key = format!("{}|{}|{}|{}", mover.id, candidate.id, lane_a, lane_b);
            let battle_id = jmath::mix_id(
                SaltDomain::Interception.salt_str(&key),
                state.game_seed,
                state.tick,
            );
            return Some(PendingBattle {
                battle_id,
                contested_lane_a: lane_a.clone(),
                contested_lane_b: lane_b.clone(),
                moving_fleet: mover.id.clone(),
                moving_owner: mover_owner.clone(),
                interceptor: candidate.id.clone(),
                interceptor_owner: candidate.owner.clone(),
            });
        }
    }
    None
}
