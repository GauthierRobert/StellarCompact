//! The influence step: accrual from the four sources, then proportional decay.

use crate::config::{BalanceProfile, Influence, Market};
use crate::state::{BuildingStatus, BuildingType, FactionId, GameState, RouteStatus, TreatyStatus};

use super::jmath;

/// Updates every faction's Influence, in faction-id order:
/// `(influence + accrual) * (1 - decayRate)` where the accrual is the sum of
///
/// * `perCapitalSystem` per owned system,
/// * `perMonument` per active Monument on owned systems,
/// * `perTradeVolume` per unit of volume on owned routes (a blockaded route
///   counts `1 - blockadeThroughputFactor` of its volume, a suspended one
///   nothing),
/// * `perActiveTreaty` per active treaty the faction is party to.
///
/// Influence is political capital: it is written straight onto the stockpile
/// and never passes through the spend ledger.
pub fn resolve(state: &mut GameState, profile: &BalanceProfile) {
    let cfg = profile.influence;
    let faction_order: Vec<FactionId> = state.factions.keys().cloned().collect();
    for fid in &faction_order {
        let accrual = capital_influence(state, fid, cfg)
            + monument_influence(state, fid, cfg)
            + trade_influence(state, fid, cfg, &profile.market)
            + treaty_influence(state, fid, cfg);
        let Some(faction) = state.factions.get_mut(fid) else {
            continue;
        };
        let accrued = faction.stockpiles.influence + accrual;
        let decayed = accrued * (1.0 - cfg.decay_rate);
        #[allow(clippy::float_cmp, reason = "exact comparison guards a no-op write")]
        if decayed != faction.stockpiles.influence {
            faction.stockpiles.influence = decayed;
        }
    }
}

fn capital_influence(state: &GameState, fid: &FactionId, cfg: Influence) -> f64 {
    if cfg.per_capital_system <= 0.0 {
        return 0.0;
    }
    let owned = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(fid))
        .count();
    jmath::len_to_f64(owned) * cfg.per_capital_system
}

fn monument_influence(state: &GameState, fid: &FactionId, cfg: Influence) -> f64 {
    if cfg.per_monument <= 0.0 {
        return 0.0;
    }
    jmath::len_to_f64(active_monuments(state, fid)) * cfg.per_monument
}

/// Number of active Monuments on systems `fid` owns.
pub(crate) fn active_monuments(state: &GameState, fid: &FactionId) -> usize {
    state
        .systems
        .values()
        .filter(|s| s.is_owned_by(fid))
        .flat_map(|s| &s.planets)
        .flat_map(|p| &p.buildings)
        .filter(|b| b.building_type == BuildingType::Monument && b.status == BuildingStatus::Active)
        .count()
}

fn trade_influence(state: &GameState, fid: &FactionId, cfg: Influence, market: &Market) -> f64 {
    if cfg.per_trade_volume <= 0.0 {
        return 0.0;
    }
    let mut total = 0.0_f64;
    for route in state.routes.values().filter(|r| r.owner == *fid) {
        let effective_volume = match route.status {
            RouteStatus::Active => route.volume,
            RouteStatus::Blockaded => route.volume * (1.0 - market.blockade_throughput_factor),
            RouteStatus::Suspended => 0.0,
        };
        total += effective_volume * cfg.per_trade_volume;
    }
    total
}

fn treaty_influence(state: &GameState, fid: &FactionId, cfg: Influence) -> f64 {
    if cfg.per_active_treaty <= 0.0 {
        return 0.0;
    }
    let active = state
        .treaties
        .values()
        .filter(|t| t.status == TreatyStatus::Active && t.involves(fid))
        .count();
    jmath::len_to_f64(active) * cfg.per_active_treaty
}
