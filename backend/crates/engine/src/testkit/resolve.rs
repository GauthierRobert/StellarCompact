//! The resolver's world: three rich factions (`alpha`, `beta`, `gamma`) and one
//! neutral system, plus profile variants tuned for combat and diplomacy tests.

use std::collections::BTreeMap;

use super::{table, validation};
use crate::config::{BalanceProfile, Combat, Diplomacy, Movement, Population, Reputation};
use crate::state::{Coords, Faction, FactionId, GameState, GameStatus};

pub use validation::{alpha, beta, rich, sys_a};

/// The third faction.
#[must_use]
pub fn gamma() -> FactionId {
    FactionId::new("gamma")
}

/// A rich, neutral-reputation faction with no tech.
#[must_use]
pub fn faction(id: FactionId) -> Faction {
    validation::faction(id, rich(), BTreeMap::new())
}

/// Three factions and one empty neutral system at tick 5 (seed 42, running).
#[must_use]
pub fn base_state() -> GameState {
    let mut neutral = validation::neutral_system(sys_a(), Vec::new());
    neutral.name = "name-A".to_owned();
    neutral.coords = Coords::new(0, 0);
    GameState::new(42, 5, GameStatus::Running, "small-default", 1)
        .with_faction(faction(alpha()))
        .with_faction(faction(beta()))
        .with_faction(faction(gamma()))
        .with_system(neutral)
}

fn population() -> Population {
    Population::new(1.0, 1.0, 0.1, 5, BTreeMap::new())
}

fn diplomacy() -> Diplomacy {
    Diplomacy::new(Reputation::new(1.0, 1.0, 1.0, 1.0), BTreeMap::new())
}

/// The minimal profile for resolution tests (movement costs 0.5 energy per lane
/// tick, interception on).
#[must_use]
pub fn profile() -> BalanceProfile {
    validation::profile_from(
        population(),
        validation::combat(),
        Movement::new(0.5, true),
        diplomacy(),
    )
}

/// [`profile`] with a full combat model (per-spec attack/defence, stance
/// modifiers, terrain bonus, partial losses) and free, uncontested movement.
#[must_use]
pub fn combat_profile() -> BalanceProfile {
    let combat = Combat {
        capture_min_attack_power: 0.0,
        militia_defense_per_pop: 0.0,
        last_stand_militia_mod: 1.0,
        tier_multipliers: table([
            ("scout", 0.5),
            ("corvette", 1.0),
            ("cruiser", 2.5),
            ("capital", 6.0),
            ("freighter", 0.0),
        ]),
        variance_band: vec![0.4, 0.6],
        defense_platform_bonus: 1.5,
        occupation_loyalty_penalty: 0.5,
        war_exhaustion_per_loss: 1.0,
        ship_attack: table([
            ("scout", 1.0),
            ("corvette", 3.0),
            ("cruiser", 6.0),
            ("capital", 12.0),
            ("freighter", 0.0),
        ]),
        ship_defense: table([
            ("scout", 1.0),
            ("corvette", 3.0),
            ("cruiser", 7.0),
            ("capital", 14.0),
            ("freighter", 1.0),
        ]),
        stance_attack_mod: table([
            ("AGGRESSIVE", 1.3),
            ("BALANCED", 1.0),
            ("DEFENSIVE", 0.7),
            ("EVASIVE", 0.5),
        ]),
        stance_defense_mod: table([
            ("AGGRESSIVE", 0.8),
            ("BALANCED", 1.0),
            ("DEFENSIVE", 1.3),
            ("EVASIVE", 1.1),
        ]),
        terrain_defense_mod: 1.25,
        loss_fraction_winner: 0.25,
        loss_fraction_loser: 0.75,
    };
    validation::profile_from(population(), combat, Movement::default(), diplomacy())
}

/// [`profile`] with distinct reputation coefficients and per-treaty enforcement
/// weights, and free, uncontested movement.
#[must_use]
pub fn diplomacy_profile() -> BalanceProfile {
    let diplomacy = Diplomacy::new(
        Reputation::new(5.0, 0.5, 15.0, 8.0),
        table([
            ("ceasefire", 1.0),
            ("nonAggression", 1.5),
            ("tradePact", 1.0),
            ("defensivePact", 2.0),
            ("alliance", 3.0),
            ("vassalage", 2.5),
        ]),
    );
    validation::profile_from(
        population(),
        validation::combat(),
        Movement::default(),
        diplomacy,
    )
}
