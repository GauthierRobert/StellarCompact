//! The production step: production, upkeep, deficit attrition and population.

use crate::config::{BalanceProfile, Population, Production};
use crate::state::{
    ActiveSystem, Biome, BuildingStatus, BuildingType, Faction, FactionId, GameState, Planet,
    ResourceBundle, Ship, SystemId, TechStatus,
};

use crate::rng::{SaltDomain, rng};
use crate::state::FleetId;

use super::jmath;
use super::ledger::SpendLedger;

/// What a producing building yields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Output {
    Energy,
    Minerals,
    Food,
    Tech,
    Influence,
}

/// The compounded production multiplier of a faction's unlocked techs, per
/// output (1.0 where no tech applies).
#[derive(Debug, Clone, Copy)]
struct TechMultipliers {
    minerals: f64,
    food: f64,
    influence: f64,
}

impl TechMultipliers {
    const fn of(self, out: Output) -> f64 {
        match out {
            Output::Minerals => self.minerals,
            Output::Food => self.food,
            Output::Influence => self.influence,
            Output::Energy | Output::Tech => 1.0,
        }
    }
}

/// Runs the passive economy pass for every faction, in faction-id order.
///
/// Per faction: gross production of its active buildings is credited to the
/// ledger and the upkeep of its active buildings and ships is escrowed (the
/// stockpile itself only changes at settlement). A faction that cannot cover
/// its energy bill produces at the brown-out factor; one that would overdraw
/// loses a share of every ship stack; population on its planets grows towards
/// the cap, or declines when food runs short.
pub fn resolve(state: &mut GameState, profile: &BalanceProfile, ledger: &mut SpendLedger) {
    let tick = state.tick;
    resolve_seeded(state, profile, ledger, 0, tick);
}

/// [`resolve`] with the match seed and tick that key the attrition rolls.
///
/// Deficit attrition removes `count x deficitAttritionRate` ships of every
/// stack of a faction in deficit: the whole part for certain, the fractional
/// part with that probability (one seeded roll per fleet and ship spec), so
/// a small fleet wears away at the configured rate instead of losing a ship
/// every tick.
///
/// Population grows, when the faction is fed, by
/// `max(colonisation.minGrowthPerTick, floor((pop + 1) x growthPerFoodSurplus))`
/// per planet, up to the planet's cap.
pub fn resolve_seeded(
    state: &mut GameState,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    game_seed: i64,
    tick: i64,
) {
    let pop_cfg = &profile.population;
    let prod_cfg = profile.production;
    let faction_order: Vec<FactionId> = state.factions.keys().cloned().collect();

    for fid in &faction_order {
        let Some(faction) = state.factions.get(fid) else {
            continue;
        };
        let system_order = owned_systems(state, fid);
        let tech = tech_multipliers(faction, profile);

        let mut production = ResourceBundle::ZERO;
        let mut upkeep = ResourceBundle::ZERO;
        for sid in &system_order {
            let Some(system) = state.systems.get(sid) else {
                continue;
            };
            for planet in &system.planets {
                production = production.plus(planet_production(planet, tech, profile));
                upkeep = upkeep.plus(planet_upkeep(planet, profile));
            }
            // Subsistence: every owned system yields a little, built up or not.
            production = production.plus(profile.colonisation.system_base_yield);
        }
        upkeep = upkeep.plus(fleet_upkeep(state, fid, profile));

        let stockpiles = faction.stockpiles;
        let energy_available = stockpiles.energy + ledger.credited_to(fid).energy;
        let energy_owed = ledger.accrued(fid).energy + upkeep.energy;
        let energy_deficit = energy_available < energy_owed;
        if energy_deficit && prod_cfg.energy_brownout_factor < 1.0 {
            production = production.scale(prod_cfg.energy_brownout_factor);
        }

        // Full warehouses: production above the storage cap is lost.
        let storage =
            profile.colonisation.storage_per_system * jmath::len_to_f64(system_order.len().max(1));
        if storage > 0.0 {
            let held = stockpiles.plus(ledger.credited_to(fid));
            let room = |have: f64, made: f64| jmath::min(made, jmath::max(0.0, storage - have));
            production.energy = room(held.energy, production.energy);
            production.minerals = room(held.minerals, production.minerals);
            production.food = room(held.food, production.food);
        }

        if !jmath::is_zero_bundle(production) {
            ledger.credit(fid, production);
        }
        if !jmath::is_zero_bundle(upkeep) {
            ledger.escrow(fid, upkeep);
        }

        let after_inflow = stockpiles.plus(ledger.credited_to(fid));
        let deficit = ledger.would_overdraw(fid, after_inflow);
        let food_deficit = after_inflow.food < ledger.accrued(fid).food;

        if deficit {
            attrite_fleets(
                state,
                fid,
                profile.resources.deficit_attrition_rate,
                game_seed,
                tick,
            );
        }
        for sid in &system_order {
            if let Some(system) = state.systems.get_mut(sid) {
                apply_population(
                    system,
                    pop_cfg,
                    profile.colonisation.min_growth_per_tick,
                    food_deficit,
                );
            }
        }
    }
}

fn owned_systems(state: &GameState, fid: &FactionId) -> Vec<SystemId> {
    state
        .systems
        .iter()
        .filter(|(_, system)| system.is_owned_by(fid))
        .map(|(id, _)| id.clone())
        .collect()
}

fn planet_production(
    planet: &Planet,
    tech: TechMultipliers,
    profile: &BalanceProfile,
) -> ResourceBundle {
    let biome_yield = biome_yield(planet.biome, profile);
    let pop_factor =
        1.0 + jmath::long_to_f64(planet.population) * profile.population.production_per_pop;
    let prod_cfg = profile.production;

    let mut out = ResourceBundle::ZERO;
    let mut mine_index = 0_i32;
    let mut buildings: Vec<_> = planet.buildings.iter().collect();
    buildings.sort_by_key(|b| b.slot_index);
    for building in buildings {
        if building.status != BuildingStatus::Active {
            continue;
        }
        let Some(output) = output_of(building.building_type) else {
            continue;
        };
        let base = component(biome_yield, output);
        let mut amount = base * pop_factor * tech.of(output);
        if building.building_type == BuildingType::Mine {
            amount *= mine_taper(mine_index, prod_cfg);
            mine_index = mine_index.wrapping_add(1);
        }
        match output {
            Output::Energy => out.energy += amount,
            Output::Minerals => out.minerals += amount,
            Output::Food => out.food += amount,
            Output::Tech => out.tech += amount,
            Output::Influence => out.influence += amount,
        }
    }
    out
}

/// Yield factor of the `mine_index`-th active mine on a planet: full up to the
/// soft cap, then `taper^(n)` for the n-th mine beyond it.
fn mine_taper(mine_index: i32, prod_cfg: Production) -> f64 {
    let past = mine_index.wrapping_sub(prod_cfg.mine_soft_cap_per_planet);
    if past < 0 {
        return 1.0;
    }
    libm::pow(prod_cfg.mine_taper_factor, f64::from(past.wrapping_add(1)))
}

fn tech_multipliers(faction: &Faction, profile: &BalanceProfile) -> TechMultipliers {
    let cfg = &profile.tech.multipliers;
    let mut result = TechMultipliers {
        minerals: 1.0,
        food: 1.0,
        influence: 1.0,
    };
    for (tech, progress) in &faction.tech_progress {
        if progress.status != TechStatus::Unlocked {
            continue;
        }
        let Some(&mult) = cfg.get(tech.as_str()) else {
            continue;
        };
        match tech.as_str() {
            "improvedExtraction" => result.minerals *= mult,
            "hydroponics" => result.food *= mult,
            "marketNetworks" | "diplomaticCorps" => result.influence *= mult,
            _ => {}
        }
    }
    result
}

const fn output_of(building_type: BuildingType) -> Option<Output> {
    match building_type {
        BuildingType::Mine => Some(Output::Minerals),
        BuildingType::SolarArray => Some(Output::Energy),
        BuildingType::Farm => Some(Output::Food),
        BuildingType::ResearchLab => Some(Output::Tech),
        BuildingType::Monument => Some(Output::Influence),
        BuildingType::MarketHub
        | BuildingType::Shipyard
        | BuildingType::DefensePlatform
        | BuildingType::Terraformer
        | BuildingType::OrbitalLattice
        | BuildingType::DysonSwarm
        | BuildingType::StellarEngine
        | BuildingType::MatrioshkaBrain
        | BuildingType::BlackHoleTap => None,
    }
}

const fn component(b: ResourceBundle, out: Output) -> f64 {
    match out {
        Output::Energy => b.energy,
        Output::Minerals => b.minerals,
        Output::Food => b.food,
        Output::Tech => b.tech,
        Output::Influence => b.influence,
    }
}

fn planet_upkeep(planet: &Planet, profile: &BalanceProfile) -> ResourceBundle {
    let upkeep = &profile.resources.upkeep;
    let mut total = ResourceBundle::ZERO;
    for building in &planet.buildings {
        if building.status != BuildingStatus::Active {
            continue;
        }
        if let Some(cost) = upkeep.get(building.building_type.config_key()) {
            total = total.plus(*cost);
        }
    }
    total
}

fn fleet_upkeep(state: &GameState, fid: &FactionId, profile: &BalanceProfile) -> ResourceBundle {
    let upkeep = &profile.resources.upkeep;
    let mut total = ResourceBundle::ZERO;
    for fleet in state.fleets.values().filter(|f| f.owner == *fid) {
        for ship in &fleet.ships {
            if let Some(cost) = upkeep.get(&ship.spec)
                && ship.count > 0
            {
                total = total.plus(cost.scale(f64::from(ship.count)));
            }
        }
    }
    total
}

/// Removes `ceil(count * rate)` ships from every stack of every fleet the
/// faction owns. Attrition thins a fleet; it does not stop it: a fleet under
/// way keeps its ETA and path and still arrives.
fn attrite_fleets(state: &mut GameState, fid: &FactionId, rate: f64, game_seed: i64, tick: i64) {
    for fleet in state.fleets.values_mut().filter(|f| f.owner == *fid) {
        let fleet_id = fleet.id.clone();
        let mut changed = false;
        let reduced: Vec<Ship> = fleet
            .ships
            .iter()
            .map(|ship| {
                let loss = attrition_loss(ship, rate, &fleet_id, game_seed, tick);
                let remaining = ship.count.wrapping_sub(loss).max(0);
                if remaining != ship.count {
                    changed = true;
                }
                Ship::new(ship.spec.clone(), remaining)
            })
            .collect();
        if changed {
            fleet.ships = reduced;
        }
    }
}

/// Grows or shrinks every planet's population; when any planet changed, the
/// system total becomes the sum of its planets.
/// Ships a stack loses to one tick of attrition: `floor(count x rate)`, plus
/// one more with probability equal to the fractional part.
fn attrition_loss(ship: &Ship, rate: f64, fleet: &FleetId, game_seed: i64, tick: i64) -> i32 {
    let exact = f64::from(ship.count) * rate;
    if ship.count <= 0 || !exact.is_finite() || exact <= 0.0 {
        return 0;
    }
    let whole = exact.floor();
    let fraction = exact - whole;
    let mut loss = jmath::ceil_to_i32(whole);
    if fraction > 0.0 {
        let key = SaltDomain::hash_string(&format!("{fleet}|{}", ship.spec));
        let mut roll = rng(game_seed, tick, SaltDomain::Attrition, key);
        if roll.next_double() < fraction {
            loss = loss.saturating_add(1);
        }
    }
    loss
}

fn apply_population(
    system: &mut ActiveSystem,
    pop_cfg: &Population,
    min_growth: i64,
    food_deficit: bool,
) {
    let mut changed = false;
    let mut system_pop = 0_i64;
    for planet in &mut system.planets {
        let cap = pop_cap(planet, pop_cfg);
        let pop = planet.population;
        let new_pop = if food_deficit {
            let decline =
                jmath::ceil_to_i64(jmath::long_to_f64(pop) * pop_cfg.decline_per_food_deficit);
            pop.wrapping_sub(decline).max(0)
        } else {
            let growth = jmath::floor_to_i64(
                jmath::long_to_f64(pop.wrapping_add(1)) * pop_cfg.growth_per_food_surplus,
            );
            let growth = growth.max(min_growth).max(0);
            // A planet above its cap (a cap-raising building was lost) holds.
            pop.max(cap.min(pop.wrapping_add(growth)))
        };
        if new_pop != pop {
            changed = true;
        }
        planet.population = new_pop;
        system_pop = system_pop.wrapping_add(new_pop);
    }
    if changed {
        system.population = system_pop;
    }
}

fn pop_cap(planet: &Planet, pop_cfg: &Population) -> i64 {
    let mut cap = pop_cfg.base_cap;
    for building in &planet.buildings {
        if building.status != BuildingStatus::Active {
            continue;
        }
        if let Some(&add) = pop_cfg
            .cap_by_building
            .get(building.building_type.config_key())
        {
            cap = cap.wrapping_add(i64::from(add));
        }
    }
    cap
}

fn biome_yield(biome: Biome, profile: &BalanceProfile) -> ResourceBundle {
    // Keyed by the canonical biome key (`gasGiant`, not `gas`); the loader
    // rejects a profile that misses a biome or names an unknown one.
    profile
        .resources
        .biome_yields
        .get(biome.config_key())
        .copied()
        .unwrap_or(ResourceBundle::ZERO)
}
