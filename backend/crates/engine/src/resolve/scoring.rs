//! Match scoring: the weighted composite that ranks factions.

use crate::config::BalanceProfile;
use crate::kardashev;
use crate::state::{Faction, FactionId, GameState, RouteStatus, TechStatus, TreatyStatus};

use super::jmath;

/// One faction's composite score.
#[derive(Debug, Clone, PartialEq)]
pub struct FactionScore {
    /// The faction.
    pub faction: FactionId,
    /// Its composite score.
    pub score: f64,
}

/// Namespace for the scoring functions (`Scoring::rank`, `Scoring::score`).
#[derive(Debug, Clone, Copy)]
pub struct Scoring;

impl Scoring {
    /// Every faction's score, best first; ties broken by faction id ascending.
    #[must_use]
    pub fn rank(state: &GameState, profile: &BalanceProfile) -> Vec<FactionScore> {
        rank(state, profile)
    }

    /// The composite score of one faction (0 for an unknown faction).
    #[must_use]
    pub fn score(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> f64 {
        score(state, faction, profile)
    }
}

/// Every faction's score, best first; ties broken by faction id ascending.
#[must_use]
pub fn rank(state: &GameState, profile: &BalanceProfile) -> Vec<FactionScore> {
    let mut scores: Vec<FactionScore> = state
        .factions
        .keys()
        .map(|fid| FactionScore {
            faction: fid.clone(),
            score: score(state, fid, profile),
        })
        .collect();
    scores.sort_by(|a, b| {
        jmath::double_cmp(b.score, a.score).then_with(|| a.faction.cmp(&b.faction))
    });
    scores
}

/// The composite score of one faction (0 for an unknown faction): the profile's
/// score weights applied to systems controlled, Influence, economic output
/// (the four physical stockpiles), unlocked techs, reputation, military
/// strength (ships weighted by tier) and diplomatic centrality (active treaties
/// plus non-suspended owned routes), plus the Kardashev weight times the
/// faction's K value.
#[must_use]
pub fn score(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> f64 {
    let Some(f) = state.factions.get(faction) else {
        return 0.0;
    };
    let w = profile.victory.score_weights;
    w.systems * jmath::len_to_f64(systems_controlled(state, faction))
        + w.influence * f.stockpiles.influence
        + w.economy * economic_output(f)
        + w.tech * jmath::len_to_f64(tech_depth(f))
        + w.reputation * f.reputation
        + w.military * military_strength(state, faction, profile)
        + w.centrality * jmath::len_to_f64(diplomatic_centrality(state, faction))
        + profile.kardashev.score_weight * kardashev::k_value(state, faction, profile)
}

/// Number of systems `faction` owns.
#[must_use]
pub fn systems_controlled(state: &GameState, faction: &FactionId) -> usize {
    state
        .systems
        .values()
        .filter(|s| s.is_owned_by(faction))
        .count()
}

fn economic_output(f: &Faction) -> f64 {
    f.stockpiles.energy + f.stockpiles.minerals + f.stockpiles.food + f.stockpiles.tech
}

fn tech_depth(f: &Faction) -> usize {
    f.tech_progress
        .values()
        .filter(|tp| tp.status == TechStatus::Unlocked)
        .count()
}

/// Ship counts weighted by tier multiplier, summed over the faction's fleets in
/// fleet-id order.
fn military_strength(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> f64 {
    let mut strength = 0.0_f64;
    for fleet in state.fleets.values().filter(|f| f.owner == *faction) {
        for ship in &fleet.ships {
            let tier = profile
                .combat
                .tier_multipliers
                .get(&ship.spec)
                .copied()
                .unwrap_or(1.0);
            strength += f64::from(ship.count) * tier;
        }
    }
    strength
}

fn diplomatic_centrality(state: &GameState, faction: &FactionId) -> usize {
    let treaties = state
        .treaties
        .values()
        .filter(|t| t.status == TreatyStatus::Active && t.involves(faction))
        .count();
    let routes = state
        .routes
        .values()
        .filter(|r| r.owner == *faction && r.status != RouteStatus::Suspended)
        .count();
    treaties + routes
}
