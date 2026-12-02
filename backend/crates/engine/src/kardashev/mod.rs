//! Kardashev scale: how much power a faction has harnessed.
//!
//! A faction's captured power (in watts) is derived purely from the state and
//! the balance profile — owned systems, population, active power-producing
//! buildings, megastructures and unlocked technologies — and mapped onto the
//! continuous Kardashev scale `K = (log10(W) - 6) / 10` (Sagan's
//! interpolation: 10^16 W is K1, 10^26 W is K2, 10^36 W is K3). The integer part
//! of `K` is the faction's tier.
//!
//! Technology multipliers scale only the *planetary* part of the budget;
//! megastructures deliver their rated output regardless, so a megastructure
//! alone can lift a faction a full tier.

use crate::compat::java_str_cmp;
use crate::config::BalanceProfile;
use crate::state::{ActiveSystem, BuildingStatus, FactionId, GameState, TechStatus};

/// Total power, in watts, harnessed by `faction`; `0.0` for an unknown faction.
///
/// Floating-point accumulation order is fixed (systems, then planets in list
/// order, then buildings by slot; technologies by id) so the result is bit-for-bit
/// reproducible.
#[must_use]
pub fn captured_watts(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> f64 {
    let Some(owner) = state.factions.get(faction) else {
        return 0.0;
    };
    let cfg = &profile.kardashev;

    let mut planetary_buildings = 0.0_f64;
    let mut megastructures = 0.0_f64;
    let mut owned_systems = 0_i64;
    let mut population = 0_i64;
    for system in owned_systems_sorted(state, faction) {
        owned_systems += 1;
        population = population.wrapping_add(system.population);
        for planet in &system.planets {
            let mut buildings: Vec<_> = planet.buildings.iter().collect();
            buildings.sort_by_key(|b| b.slot_index);
            for building in buildings {
                if building.status != BuildingStatus::Active {
                    continue;
                }
                let Some(&watts) = cfg
                    .watts_per_building
                    .get(building.building_type.config_key())
                else {
                    continue;
                };
                if building.building_type.is_megastructure() {
                    megastructures += watts;
                } else {
                    planetary_buildings += watts;
                }
            }
        }
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "counts widen to f64 exactly as the rules define"
    )]
    let mut planetary = planetary_buildings
        + cfg.base_watts_per_system * owned_systems as f64
        + cfg.population_watt_factor * population as f64;

    // `tech_progress` is ordered by tech id, the order the multipliers compound in.
    let mut multiplier = 1.0_f64;
    for (tech, progress) in &owner.tech_progress {
        if progress.status != TechStatus::Unlocked {
            continue;
        }
        if let Some(m) = cfg.tech_watt_multipliers.get(tech.as_str()) {
            multiplier *= m;
        }
    }
    planetary *= multiplier;
    planetary + megastructures
}

/// The faction's position on the continuous Kardashev scale.
#[must_use]
pub fn k_value(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> f64 {
    k_from_watts(captured_watts(state, faction, profile))
}

/// The faction's Kardashev tier: the integer part of [`k_value`].
#[must_use]
pub fn tier(state: &GameState, faction: &FactionId, profile: &BalanceProfile) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "saturating float-to-int, as in the rules"
    )]
    let tier = libm::floor(k_value(state, faction, profile)) as i32;
    tier
}

/// Maps watts onto the Kardashev scale: `(log10(W) - 6) / 10`, floored at 0.
/// Anything at or below one watt (including NaN-free zero/negative input) is 0.
#[must_use]
pub fn k_from_watts(watts: f64) -> f64 {
    if watts <= 1.0 {
        return 0.0;
    }
    let k = (libm::log10(watts) - 6.0) / 10.0;
    if k < 0.0 { 0.0 } else { k }
}

/// The systems `faction` owns, in the summation order of the original engine.
///
/// That engine sorted by the *record rendering* of the id (`SystemId[value=X]`),
/// i.e. by `X` followed by `]`. This differs from plain id order only when one id
/// is a prefix of another and the next character sorts below `]` (digits and
/// upper-case letters do), and it matters only through floating-point summation
/// order — but it is reproduced so both engines agree to the last bit.
fn owned_systems_sorted<'a>(state: &'a GameState, faction: &FactionId) -> Vec<&'a ActiveSystem> {
    let mut owned: Vec<(String, &ActiveSystem)> = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(faction))
        .map(|s| (format!("{}]", s.id), s))
        .collect();
    owned.sort_by(|(a, _), (b, _)| java_str_cmp(a, b));
    owned.into_iter().map(|(_, s)| s).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::state::{
        Biome, Building, BuildingType, Coords, Faction, GameStatus, Planet, PlanetId,
        ResourceBundle, SystemId, TechId, TechProgress,
    };

    fn profile() -> BalanceProfile {
        BalanceProfile::small_default()
    }

    fn faction_id() -> FactionId {
        FactionId::new("a")
    }

    fn system(id: &str, buildings: Vec<Building>) -> ActiveSystem {
        ActiveSystem {
            id: SystemId::new(id),
            name: "Sys".to_owned(),
            coords: Coords::new(0, 0),
            owner: Some(faction_id()),
            planets: vec![Planet::new(
                PlanetId::new("p1"),
                Biome::Oceanic,
                4,
                1000,
                buildings,
            )],
            population: 1000,
            loyalty: 1.0,
        }
    }

    fn state_with(building: BuildingType, status: BuildingStatus, techs: &[&str]) -> GameState {
        let tech_progress: BTreeMap<_, _> = techs
            .iter()
            .map(|t| {
                let id = TechId::new(*t);
                (id.clone(), TechProgress::new(id, TechStatus::Unlocked, 0))
            })
            .collect();
        GameState::new(1, 0, GameStatus::Running, "small-default", 1)
            .with_faction(Faction::new(
                faction_id(),
                "A",
                0.0,
                ResourceBundle::ZERO,
                tech_progress,
            ))
            .with_system(system("s1", vec![Building::new(0, building, status, 0)]))
    }

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-12 * expected.abs().max(1.0),
            "{actual} vs {expected}"
        );
    }

    #[test]
    fn k_from_watts_hits_the_sagan_anchors() {
        assert!((k_from_watts(1e16) - 1.0).abs() < 1e-6);
        assert!((k_from_watts(1e26) - 2.0).abs() < 1e-6);
        assert!((k_from_watts(1e36) - 3.0).abs() < 1e-6);
        assert!(k_from_watts(1e20) < k_from_watts(1e21));
        assert_eq!(k_from_watts(0.0), 0.0);
        assert_eq!(k_from_watts(-5.0), 0.0);
        assert_eq!(k_from_watts(1.0), 0.0);
        // 100 W is below the 10^6 W origin of the scale: clamped, not negative.
        assert_eq!(k_from_watts(100.0), 0.0);
    }

    /// Values recorded from the original JVM implementation.
    #[test]
    fn k_from_watts_matches_reference_values() {
        close(k_from_watts(1e16), 1.0);
        close(k_from_watts(1e26), 2.0);
        close(k_from_watts(1e36), 3.0);
        close(k_from_watts(2e26), 2.030_102_999_566_398);
        close(k_from_watts(1.500_000_000_000_1e26), 2.017_609_125_905_571);
    }

    #[test]
    fn tech_tree_paces_the_climb() {
        let times = &profile().tech.times;
        assert!(times["orbitalCollectors"] > times["corvetteDoctrine"]);
        assert!(times["dysonTheory"] > times["orbitalCollectors"]);
        assert!(times["stellarMastery"] > times["planetaryUnification"]);
        assert!(times["galacticAscendancy"] > times["stellarMastery"]);
        assert!(times["galacticAscendancy"] >= times["corvetteDoctrine"] * 20);
    }

    #[test]
    fn megastructures_are_configured() {
        let p = profile();
        assert!(p.construction.build_times.contains_key("dysonSwarm"));
        assert!(p.construction.costs.contains_key("dysonSwarm"));
        assert!(p.kardashev.watts_per_building.contains_key("dysonSwarm"));
        assert!(
            p.tech.unlocks["dysonTheory"]
                .iter()
                .any(|u| u == "dysonSwarm")
        );
        assert!(BuildingType::DysonSwarm.is_megastructure());
        assert!(!BuildingType::SolarArray.is_megastructure());
    }

    #[test]
    fn an_active_dyson_swarm_reaches_tier_two() {
        let state = state_with(BuildingType::DysonSwarm, BuildingStatus::Active, &[]);
        assert_eq!(tier(&state, &faction_id(), &profile()), 2);
        assert!(k_value(&state, &faction_id(), &profile()) >= 2.0);
    }

    #[test]
    fn an_unfinished_megastructure_contributes_nothing() {
        let state = state_with(
            BuildingType::DysonSwarm,
            BuildingStatus::UnderConstruction,
            &[],
        );
        assert!(tier(&state, &faction_id(), &profile()) < 2);
    }

    #[test]
    fn a_black_hole_tap_reaches_tier_three() {
        let state = state_with(BuildingType::BlackHoleTap, BuildingStatus::Active, &[]);
        assert_eq!(tier(&state, &faction_id(), &profile()), 3);
    }

    #[test]
    fn calculation_is_deterministic() {
        let state = state_with(BuildingType::DysonSwarm, BuildingStatus::Active, &[]);
        let first = captured_watts(&state, &faction_id(), &profile());
        let second = captured_watts(&state, &faction_id(), &profile());
        assert_eq!(first.to_bits(), second.to_bits());
    }

    #[test]
    fn an_unknown_faction_has_no_power() {
        let state = state_with(BuildingType::DysonSwarm, BuildingStatus::Active, &[]);
        let ghost = FactionId::new("ghost");
        assert_eq!(captured_watts(&state, &ghost, &profile()), 0.0);
        assert_eq!(tier(&state, &ghost, &profile()), 0);
    }

    /// Watts are pure `+`/`*` arithmetic, so they must equal the original JVM
    /// implementation's output exactly; `K` goes through `log10`.
    #[test]
    fn captured_watts_match_reference_values_exactly() {
        let techs = ["planetaryUnification", "stellarMastery"];
        let cases: [(BuildingType, f64, f64, i32); 3] = [
            (
                BuildingType::DysonSwarm,
                1.500_000_000_023_519_9e26,
                2.017_609_125_906_249,
                2,
            ),
            (BuildingType::BlackHoleTap, 2.0e36, 3.030_102_999_566_398, 3),
            (
                BuildingType::SolarArray,
                3.023_999_999_999_999_5e15,
                0.948_058_178_682_916_8,
                0,
            ),
        ];
        for (building, watts, k, expected_tier) in cases {
            let state = state_with(building, BuildingStatus::Active, &techs);
            let actual = captured_watts(&state, &faction_id(), &profile());
            assert_eq!(actual.to_bits(), watts.to_bits(), "{building}: {actual}");
            close(k_value(&state, &faction_id(), &profile()), k);
            assert_eq!(tier(&state, &faction_id(), &profile()), expected_tier);
        }
    }

    #[test]
    fn systems_are_summed_in_reference_order() {
        // "s1" is a prefix of "s10": plain order puts "s1" first, the reference
        // order ("s1]" vs "s10]") puts "s10" first because '0' < ']'.
        let state = GameState::new(1, 0, GameStatus::Running, "small-default", 1)
            .with_system(system("s1", vec![]))
            .with_system(system("s10", vec![]))
            .with_system(system("s2", vec![]));
        let order: Vec<_> = owned_systems_sorted(&state, &faction_id())
            .into_iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(order, ["s10", "s1", "s2"]);
    }
}
