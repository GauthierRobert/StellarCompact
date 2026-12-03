//! The server-side fog-of-war filter: `GameState` → one faction's [`WorldView`].
//!
//! # Security posture: default-deny
//!
//! Agents and clients are untrusted. Nothing about another faction enters a view
//! unless one of the rules below grants it, and what is not in the view cannot be
//! coaxed out of an agent by prompt injection. When adding a field, the question
//! is never "is this harmful?" but "which rule makes this visible?".
//!
//! What a faction observes:
//!
//! * **Own systems and fleets — in full** (planet roster, free slots, shipyard),
//!   with the lanes leaving each own system and each own fleet's location. Those
//!   lanes only ever name systems the sensor rule below already reveals.
//! * **Own wars** — the factions the observer is at war with.
//! * **Revealed neighbours — ownership, rough strength, last-seen tick only.** A
//!   foreign or neutral system is revealed by
//!   1. *sensor range*: it is one lane hop from a system the faction owns or has
//!      a fleet located at (per the supplied [`SystemAdjacency`]; without one this
//!      rule reveals nothing), or it hosts one of the faction's fleets; or
//!   2. *allied vision*: its owner shares an **active** `ALLIANCE` with the faction.
//!
//!   A neutral system the faction has an idle fleet parked at additionally exposes
//!   its planet ids and that fleet, so it can be colonised. Unrevealed systems are
//!   absent entirely.
//! * **Public ledgers**: every faction's reputation; treaties the faction is a
//!   party to; trade offers addressed to it.
//!
//! Never included: other factions' stockpiles, tech, planets, buildings, fleets
//! (even adjacent ones), orders not addressed to the observer, treaties between
//! third parties, wars between third parties, routes.
//!
//! Public by rule and listed for everyone: the running victory holds (who is
//! on course to win, by which condition, since when — what `VictoryImminent`
//! announced) and, with a profile, the match's victory rules (primary and
//! alternate condition, thresholds, hold lengths: profile configuration).
//! A sighted enemy route additionally says whether it is under escort after a
//! raid — exactly what ordering the raid would tell its raider for nothing.
//!
//! The projection is pure and every list is sorted by id, so the same state
//! always yields the same view.

use std::collections::{BTreeMap, BTreeSet};

use stellar_engine::action::EspionageOperation;
use stellar_engine::config::BalanceProfile;
use stellar_engine::resolve::{combat, development, market, routes, shipyard, trade, victory};
use stellar_engine::state::{
    ActiveSystem, Biome, BuildingStatus, BuildingType, Faction, FactionId, Fleet, FleetId,
    GameState, Planet, RouteId, SystemId, TechId, TechStatus, TreatyStatus, TreatyType, marks,
};

use super::{
    FleetView, InboxMessage, NeighbourView, OfferView, OrderView, PlanetView, RepEntry, RouteView,
    RulesView, SelfView, ShipBuildView, ShipRuleView, SightedRouteView, SystemAdjacency,
    SystemView, TradeOfferView, TreatyView, VictoryAlternateView, VictoryHoldView, WorldView,
};

/// A view could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ViewError {
    /// The observer is not a faction of the state.
    #[error("unknown faction '{0}'")]
    UnknownFaction(FactionId),
}

/// Builds fog-filtered [`WorldView`]s. See the [module docs](self) for the rules.
#[derive(Debug, Clone, Copy)]
pub struct WorldViewBuilder;

impl WorldViewBuilder {
    /// Builds `observer`'s view of `state`, delivering `inbox` (the negotiation
    /// messages addressed to it, in delivery order) verbatim.
    ///
    /// # Errors
    /// [`ViewError::UnknownFaction`] if `observer` is not in `state`.
    pub fn build(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
        inbox: &[InboxMessage],
    ) -> Result<WorldView, ViewError> {
        Self::project(state, adjacency, observer, inbox, None)
    }

    /// [`build`](Self::build) plus everything that needs the match's balance
    /// profile: the `rules` price list, `terraformReady` / `terraformsTo` on own
    /// planets and `canCapture` on own fleets. The profile is public
    /// configuration; nothing about another faction is derived from it.
    ///
    /// # Errors
    /// [`ViewError::UnknownFaction`] if `observer` is not in `state`.
    pub fn build_with_profile(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
        inbox: &[InboxMessage],
        profile: &BalanceProfile,
    ) -> Result<WorldView, ViewError> {
        Self::project(state, adjacency, observer, inbox, Some(profile))
    }

    fn project(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
        inbox: &[InboxMessage],
        profile: Option<&BalanceProfile>,
    ) -> Result<WorldView, ViewError> {
        let me = state
            .factions
            .get(observer)
            .ok_or_else(|| ViewError::UnknownFaction(observer.clone()))?;

        let allies = active_allies(state, observer);
        let sensor_reach = sensor_reach(state, adjacency, observer);

        let mut own_systems = Vec::new();
        let mut neighbours = Vec::new();
        for system in state.systems.values() {
            if system.is_owned_by(observer) {
                own_systems.push(own_system_view(system, adjacency, profile));
                continue;
            }
            // Foreign or neutral: included only if a visibility rule reveals it.
            let by_sensor = sensor_reach.contains(&system.id);
            let by_ally = system.owner.as_ref().is_some_and(|o| allies.contains(o));
            if !by_sensor && !by_ally {
                continue;
            }
            // Planet ids only for a neutral the observer physically occupies.
            let colony_fleet = if system.owner.is_none() {
                idle_own_fleet_at(state, observer, &system.id)
            } else {
                None
            };
            let colonisable_planets = if colony_fleet.is_some() {
                let mut ids: Vec<_> = system.planets.iter().map(|p| p.id.clone()).collect();
                ids.sort();
                ids
            } else {
                Vec::new()
            };
            neighbours.push(NeighbourView {
                system_id: system.id.clone(),
                owner: system.owner.clone(),
                rough_strength: rough_strength(state, system, profile),
                last_seen_tick: state.tick,
                explored: true,
                surveyed: me.has_explored(&system.id),
                colonisable_planets,
                reachable_via_fleet: colony_fleet,
            });
        }

        let own_fleets = state
            .fleets
            .values()
            .filter(|f| f.owner == *observer)
            .map(|f| fleet_view(f, adjacency, profile))
            .collect();

        let treaties = state
            .treaties
            .values()
            .filter(|t| t.parties.contains(observer))
            .map(|t| TreatyView {
                id: t.id.clone(),
                treaty_type: t.treaty_type,
                parties: t.parties.clone(),
                status: t.status,
            })
            .collect();

        let reputations = state
            .factions
            .values()
            .map(|f| RepEntry {
                faction_id: f.id.clone(),
                reputation: f.reputation,
            })
            .collect();

        // Legacy directed market orders and directed trade offers share the
        // offer id space; both are listed, by ascending id.
        let mut pending_offers: Vec<OfferView> = state
            .market_orders
            .values()
            .filter(|o| o.addressee.as_ref() == Some(observer))
            .map(|o| OfferView {
                id: o.id.clone(),
                from: o.faction.clone(),
                expires_tick: o.expires_tick,
            })
            .chain(
                state
                    .trade_offers
                    .values()
                    .filter(|o| o.to == *observer)
                    .map(|o| OfferView {
                        id: o.id.clone(),
                        from: o.from.clone(),
                        expires_tick: o.expires_tick,
                    }),
            )
            .collect();
        pending_offers.sort_by(|a, b| a.id.cmp(&b.id));

        let revealed: BTreeSet<&SystemId> = neighbours
            .iter()
            .map(|n: &NeighbourView| &n.system_id)
            .collect();
        let trade_hubs = state
            .systems
            .values()
            .filter(|s| s.is_owned_by(observer) || revealed.contains(&s.id))
            .filter(|s| trade::can_trade_at(state, observer, s))
            .map(|s| s.id.clone())
            .collect();

        Ok(WorldView {
            tick: state.tick,
            self_view: SelfView {
                id: me.id.clone(),
                name: me.name.clone(),
                reputation: me.reputation,
                stockpiles: me.stockpiles,
                tech_known: techs_with(me, TechStatus::Unlocked),
                tech_researching: techs_with(me, TechStatus::Researching),
            },
            own_systems,
            own_fleets,
            neighbours,
            treaties,
            reputations,
            pending_offers,
            events: Vec::new(),
            inbox: inbox.to_vec(),
            at_war_with: at_war_with(state, observer),
            ship_builds: state
                .ship_builds
                .values()
                .filter(|b| b.owner == *observer)
                .map(|b| ShipBuildView {
                    id: b.id.clone(),
                    system: b.system.clone(),
                    ship_spec: b.spec.clone(),
                    remaining_ticks: b.remaining_ticks,
                })
                .collect(),
            routes: state
                .routes
                .values()
                .filter(|r| r.owner == *observer)
                .map(|r| RouteView {
                    id: r.id.clone(),
                    system_a: r.system_a.clone(),
                    system_b: r.system_b.clone(),
                    status: r.status,
                    volume: r.volume,
                })
                .collect(),
            sighted_routes: sighted_routes(state, adjacency, observer, profile),
            trade_offers: state
                .trade_offers
                .values()
                .filter(|o| o.from == *observer || o.to == *observer)
                .map(|o| TradeOfferView {
                    id: o.id.clone(),
                    from: o.from.clone(),
                    to: o.to.clone(),
                    give: o.give,
                    receive: o.receive,
                    expires_tick: o.expires_tick,
                })
                .collect(),
            orders: state
                .market_orders
                .values()
                .filter(|o| o.faction == *observer && !o.is_directed() && o.is_live())
                .map(|o| OrderView {
                    id: o.id.clone(),
                    hub: o.hub_system.clone(),
                    side: o.side,
                    resource: o.resource,
                    quantity: o.quantity,
                    price: o.price,
                    expires_tick: o.expires_tick,
                })
                .collect(),
            trade_hubs,
            victory_holds: state
                .victory_holds
                .iter()
                .map(|(kind, hold)| {
                    let rule = profile.and_then(|p| victory::hold_rule(p, kind));
                    VictoryHoldView {
                        kind: kind.clone(),
                        holders: hold.holders.clone(),
                        since_tick: hold.since_tick,
                        condition: rule.map(|(condition, _)| condition.name().to_owned()),
                        required_ticks: rule.map(|(_, required)| required),
                    }
                })
                .collect(),
            rules: profile.map(|profile| rules_view(state, me, profile)),
        })
    }

    /// [`build`](Self::build) with nothing in the inbox.
    ///
    /// # Errors
    /// [`ViewError::UnknownFaction`] if `observer` is not in `state`.
    pub fn build_without_inbox(
        state: &GameState,
        adjacency: &SystemAdjacency,
        observer: &FactionId,
    ) -> Result<WorldView, ViewError> {
        Self::build(state, adjacency, observer, &[])
    }
}

/// Factions sharing vision with `observer`: the other parties of its ACTIVE
/// alliances. A proposed, expired or broken alliance grants nothing.
fn active_allies<'a>(state: &'a GameState, observer: &FactionId) -> BTreeSet<&'a FactionId> {
    state
        .treaties
        .values()
        .filter(|t| {
            t.treaty_type == TreatyType::Alliance
                && t.status == TreatyStatus::Active
                && t.parties.contains(observer)
        })
        .flat_map(|t| t.parties.iter())
        .filter(|party| *party != observer)
        .collect()
}

/// Systems in `observer`'s sensor footprint: those it owns, those its fleets are
/// located at, and their one-hop lane neighbours.
fn sensor_reach<'a>(
    state: &'a GameState,
    adjacency: &'a SystemAdjacency,
    observer: &FactionId,
) -> BTreeSet<&'a SystemId> {
    let mut anchors: BTreeSet<&SystemId> = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(observer))
        .map(|s| &s.id)
        .collect();
    anchors.extend(
        state
            .fleets
            .values()
            .filter(|f| f.owner == *observer)
            .filter_map(|f| f.location.as_ref()),
    );
    let mut reach = anchors.clone();
    for anchor in anchors {
        reach.extend(adjacency.neighbours(anchor));
    }
    reach
}

/// True iff the fleet has a non-empty travel path.
fn en_route(fleet: &Fleet) -> bool {
    fleet.enroute_path.as_ref().is_some_and(|p| !p.is_empty())
}

/// The lowest-id fleet of `observer` parked (not en route) at `system`.
fn idle_own_fleet_at(
    state: &GameState,
    observer: &FactionId,
    system: &SystemId,
) -> Option<FleetId> {
    // `fleets` iterates in ascending id order, so the first match is the lowest id.
    state
        .fleets
        .values()
        .find(|f| f.owner == *observer && !en_route(f) && f.location.as_ref() == Some(system))
        .map(|f| f.id.clone())
}

/// The factions `observer` is at war with, ascending and distinct.
fn at_war_with(state: &GameState, observer: &FactionId) -> Vec<FactionId> {
    let enemies: BTreeSet<FactionId> = state
        .wars
        .iter()
        .filter(|war| war.involves(observer))
        .map(|war| {
            if war.a() == observer {
                war.b()
            } else {
                war.a()
            }
        })
        .cloned()
        .collect();
    enemies.into_iter().collect()
}

/// The lane neighbours of `system`, ascending and distinct.
fn lane_neighbours(adjacency: &SystemAdjacency, system: &SystemId) -> Vec<SystemId> {
    let sorted: BTreeSet<&SystemId> = adjacency.neighbours(system).iter().collect();
    sorted.into_iter().cloned().collect()
}

fn techs_with(me: &Faction, status: TechStatus) -> Vec<TechId> {
    let mut known: Vec<TechId> = me
        .tech_progress
        .values()
        .filter(|tp| tp.status == status)
        .map(|tp| tp.tech_id.clone())
        .collect();
    known.sort();
    known
}

/// Enemy routes an own fleet could strike now: the observer is at war with
/// the route's owner and has a fleet parked at one of its endpoints or one
/// lane hop from it (a fleet watches the traffic around it). Ascending by id.
fn sighted_routes(
    state: &GameState,
    adjacency: &SystemAdjacency,
    observer: &FactionId,
    profile: Option<&BalanceProfile>,
) -> Vec<SightedRouteView> {
    // A raid ordered on this view resolves on `state.tick`: it finds the
    // route escorted while the last raid is less than the cooldown ago.
    let cooldown = profile.map_or(0, |p| i64::from(p.routes.raid_cooldown_ticks));
    let escorted = |route: &RouteId| {
        cooldown > 0
            && state
                .marks
                .get(&marks::raid(route))
                .is_some_and(|last| state.tick.saturating_sub(*last) < cooldown)
    };
    let enemies = at_war_with(state, observer);
    if enemies.is_empty() {
        return Vec::new();
    }
    let in_range = |fleet: &Fleet, system: &SystemId| {
        fleet.owner == *observer
            && !en_route(fleet)
            && fleet
                .location
                .as_ref()
                .is_some_and(|at| at == system || adjacency.neighbours(at).contains(system))
    };
    state
        .routes
        .values()
        .filter(|route| enemies.contains(&route.owner))
        .filter_map(|route| {
            [&route.system_a, &route.system_b]
                .into_iter()
                .find_map(|end| {
                    // `fleets` iterates by ascending id: the lowest id in range.
                    state
                        .fleets
                        .values()
                        .find(|fleet| in_range(fleet, end))
                        .map(|fleet| (end, fleet))
                })
                .map(|(end, fleet)| SightedRouteView {
                    id: route.id.clone(),
                    owner: route.owner.clone(),
                    at: end.clone(),
                    status: route.status,
                    via_fleet: fleet.id.clone(),
                    escorted: escorted(&route.id),
                })
        })
        .collect()
}

/// Remaining slots under a cap, never negative.
fn slots_free(cap: usize, used: usize) -> i32 {
    i32::try_from(cap.saturating_sub(used)).unwrap_or(i32::MAX)
}

/// The price list for `me`: profile costs filtered to what `me` has unlocked.
fn rules_view(state: &GameState, me: &Faction, profile: &BalanceProfile) -> RulesView {
    let ships = profile
        .shipyard
        .costs
        .keys()
        .filter(|spec| development::capability_unlocked(me, spec, profile))
        .map(|spec| {
            (
                spec.clone(),
                ShipRuleView {
                    cost: profile.shipyard.cost_of(spec),
                    build_ticks: profile.shipyard.build_ticks_of(spec),
                },
            )
        })
        .collect();
    let buildings = BuildingType::ALL
        .iter()
        .filter(|b| development::capability_unlocked(me, b.config_key(), profile))
        .filter_map(|b| {
            profile
                .construction
                .costs
                .get(b.config_key())
                .map(|cost| (b.name().to_owned(), *cost))
        })
        .collect();
    let research = profile
        .tech
        .costs
        .iter()
        .filter_map(|(tech, cost)| TechId::try_new(tech.as_str()).ok().map(|id| (id, *cost)))
        .filter(|(id, _)| {
            !me.tech_progress.contains_key(id) && development::prerequisites_met(me, id, profile)
        })
        .collect();
    let espionage = EspionageOperation::ALL
        .iter()
        .filter_map(|op| {
            profile
                .espionage
                .cost
                .get(op.config_key())
                .map(|cost| (op.name().to_owned(), *cost))
        })
        .collect();
    let cap = |n: i32| usize::try_from(n).unwrap_or(0);
    let biome_yields = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(&me.id))
        .flat_map(|s| s.planets.iter())
        .filter_map(|p| {
            profile
                .resources
                .biome_yields
                .get(p.biome.config_key())
                .map(|yields| (p.biome.name().to_owned(), *yields))
        })
        .collect();
    RulesView {
        colony_cost: stellar_engine::resolve::colony_cost(state, &me.id, profile),
        system_base_yield: profile.colonisation.system_base_yield,
        storage_cap: profile.colonisation.storage_per_system
            * f64::from(
                u32::try_from(
                    state
                        .systems
                        .values()
                        .filter(|s| s.is_owned_by(&me.id))
                        .count()
                        .max(1),
                )
                .unwrap_or(u32::MAX),
            ),
        system_defense_per_pop: combat::militia_defense(1, profile),
        biome_yields,
        terraform_step_cost: profile.construction.terraform_step_cost,
        ships,
        buildings,
        research,
        espionage,
        ship_queue_per_system: profile.shipyard.max_queue_per_system,
        fleet_slots_free: slots_free(
            cap(profile.shipyard.max_fleets_per_faction),
            shipyard::fleets_of(state, &me.id),
        ),
        route_setup_cost_per_volume: profile.routes.setup_cost_per_volume,
        route_max_volume: profile.routes.max_volume,
        route_slots_free: slots_free(
            routes::capacity(state, &me.id, profile),
            routes::owned_count(state, &me.id),
        ),
        offer_slots_free: slots_free(
            cap(profile.trade.max_open_offers_per_faction),
            trade::open_offers_of(state, &me.id),
        ),
        order_slots_free: slots_free(
            cap(profile.trade.max_open_orders_per_faction),
            trade::open_orders_of(state, &me.id),
        ),
        market_currency: market::currency_of(profile),
        victory_condition: profile.victory.active.name().to_owned(),
        victory_hold_ticks: victory::required_hold_ticks(profile),
        victory_thresholds: named(victory::thresholds_for(
            profile,
            profile.victory.active,
            state.factions.len(),
        )),
        victory_alternate: profile.victory.alternate.map(|kind| VictoryAlternateView {
            condition: kind.name().to_owned(),
            hold_ticks: victory::alternate_hold_ticks(profile).unwrap_or(0),
            thresholds: named(victory::thresholds_for(profile, kind, state.factions.len())),
        }),
        hard_tick_limit: i64::from(profile.victory.hard_tick_limit.max(0)),
    }
}

fn named(thresholds: BTreeMap<&'static str, f64>) -> BTreeMap<String, f64> {
    thresholds
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// The next rung of the terraform ladder above `biome`, if any.
fn terraforms_to(biome: Biome, profile: &BalanceProfile) -> Option<Biome> {
    let next = profile
        .construction
        .terraform_chain
        .get(biome.config_key())?;
    Biome::ALL
        .iter()
        .copied()
        .find(|candidate| candidate.config_key() == next)
}

fn own_system_view(
    system: &ActiveSystem,
    adjacency: &SystemAdjacency,
    profile: Option<&BalanceProfile>,
) -> SystemView {
    let has_shipyard = system
        .planets
        .iter()
        .flat_map(|p| p.buildings.iter())
        .any(|b| b.building_type == BuildingType::Shipyard);
    let mut owned_planets: Vec<PlanetView> = system
        .planets
        .iter()
        .map(|planet| planet_view(planet, profile))
        .collect();
    // Stable sort: planets sharing an id keep roster order.
    owned_planets.sort_by(|a, b| a.id.cmp(&b.id));
    SystemView {
        id: system.id.clone(),
        name: system.name.clone(),
        owned: true,
        owned_planets,
        has_shipyard,
        lane_neighbours: lane_neighbours(adjacency, &system.id),
        has_active_shipyard: system
            .planets
            .iter()
            .flat_map(|p| p.buildings.iter())
            .any(|b| {
                b.building_type == BuildingType::Shipyard && b.status == BuildingStatus::Active
            }),
        buildings: system.planets.iter().flat_map(|p| p.buildings.iter()).fold(
            BTreeMap::new(),
            |mut counts, b| {
                let count: &mut i32 = counts.entry(b.building_type.name().to_owned()).or_default();
                *count = count.saturating_add(1);
                counts
            },
        ),
    }
}

fn planet_view(planet: &Planet, profile: Option<&BalanceProfile>) -> PlanetView {
    let slots = usize::try_from(planet.slots_total).unwrap_or(0);
    let mut occupied = vec![false; slots];
    for building in &planet.buildings {
        if let Some(slot) = usize::try_from(building.slot_index)
            .ok()
            .and_then(|index| occupied.get_mut(index))
        {
            *slot = true;
        }
    }
    let free_slots = occupied.iter().filter(|taken| !**taken).count();
    let first_free_slot = occupied.iter().position(|taken| !*taken);
    PlanetView {
        id: planet.id.clone(),
        slots_total: planet.slots_total,
        // Both are bounded by `slots_total`, an `i32`.
        free_slots: i32::try_from(free_slots).unwrap_or(i32::MAX),
        first_free_slot: first_free_slot
            .and_then(|index| i32::try_from(index).ok())
            .unwrap_or(-1),
        biome: Some(planet.biome),
        has_terraformer: planet
            .buildings
            .iter()
            .any(|b| b.building_type == BuildingType::Terraformer),
        terraform_ready: profile.is_some_and(|p| development::terraform_ready(planet, p)),
        terraforms_to: profile.and_then(|p| terraforms_to(planet.biome, p)),
    }
}

fn fleet_view(
    fleet: &Fleet,
    adjacency: &SystemAdjacency,
    profile: Option<&BalanceProfile>,
) -> FleetView {
    FleetView {
        lane_neighbours: fleet
            .location
            .as_ref()
            .map_or_else(Vec::new, |at| lane_neighbours(adjacency, at)),
        id: fleet.id.clone(),
        location: fleet.location.clone(),
        en_route: en_route(fleet),
        stance: fleet.stance,
        total_ships: fleet
            .ships
            .iter()
            .fold(0i32, |sum, ship| sum.wrapping_add(ship.count)),
        can_capture: profile.is_some_and(|p| combat::can_capture(fleet, p)),
        strength: profile.map_or(0, |p| {
            // Saturating float-to-int: a fleet's power is far inside `i32`.
            #[allow(clippy::cast_possible_truncation)]
            {
                combat::attack_power(fleet, p).floor() as i32
            }
        }),
    }
}

/// A coarse strength bucket derived from population scale only: the
/// population, scaled — when the view is built with a profile — by the
/// profile's last-stand militia multiplier while the system is the last one
/// its owner has (`combat::militia_strength`). Who owns how many systems is
/// public (every colony and capture is announced), so this reveals nothing.
fn rough_strength(
    state: &GameState,
    system: &ActiveSystem,
    profile: Option<&BalanceProfile>,
) -> i32 {
    let strength = profile.map_or(system.population, |profile| {
        combat::militia_strength(state, system, profile)
    });
    // Saturate at the top; the low 32 bits below (the reference behaviour for a
    // population under `i32::MIN`, which a valid state never has).
    #[allow(clippy::cast_possible_truncation)]
    {
        strength.min(i64::from(i32::MAX)) as i32
    }
}
