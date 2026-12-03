//! Trade routes: founding them, keeping their status honest, and paying out.
//!
//! * [`establish`] founds a route for an `EstablishRoute` order.
//! * [`refresh`] runs at the start of the interdiction step: it drops routes
//!   whose owner lost both endpoints, suspends routes whose far endpoint is
//!   no longer the owner's or a trade partner's, and lifts blockades no
//!   hostile fleet sustains.
//! * [`pay`] runs at the start of the production step: every working route
//!   mints its yield and charges its upkeep.

use crate::config::BalanceProfile;
use crate::map::LaneNetwork;
use crate::state::{
    BuildingStatus, BuildingType, FactionId, GameState, PhysicalResource, ResourceBundle, Route,
    RouteId, RouteKind, RouteStatus, SystemId,
};

use super::combat::in_strike_range;
use super::event::PublicEvent;
use super::jmath;
use super::ledger::SpendLedger;
use super::trade::trade_partners;

/// The id of `owner`'s route between `a` and `b` (endpoint order does not
/// matter).
#[must_use]
pub fn route_id(owner: &FactionId, a: &SystemId, b: &SystemId) -> Option<RouteId> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    RouteId::try_new(format!("route:{owner}:{lo}:{hi}")).ok()
}

/// Routes `owner` may run at once:
/// `routes.baseRoutesPerFaction + routes.routesPerMarketHub x active hubs`.
#[must_use]
pub fn capacity(state: &GameState, owner: &FactionId, profile: &BalanceProfile) -> usize {
    let hubs = state
        .systems
        .values()
        .filter(|s| s.is_owned_by(owner))
        .flat_map(|s| s.planets.iter())
        .flat_map(|p| p.buildings.iter())
        .filter(|b| {
            b.building_type == BuildingType::MarketHub && b.status == BuildingStatus::Active
        })
        .count();
    let cfg = &profile.routes;
    let base = usize::try_from(cfg.base_routes_per_faction).unwrap_or(0);
    let per_hub = usize::try_from(cfg.routes_per_market_hub).unwrap_or(0);
    base.saturating_add(per_hub.saturating_mul(hubs))
}

/// Routes `owner` currently runs (any status).
#[must_use]
pub fn owned_count(state: &GameState, owner: &FactionId) -> usize {
    state.routes.values().filter(|r| r.owner == *owner).count()
}

/// The one-off cost of founding a route of `volume`.
#[must_use]
pub fn setup_cost(volume: f64, profile: &BalanceProfile) -> ResourceBundle {
    profile.routes.setup_cost_per_volume.scale(volume)
}

/// True iff `owner` may run a route between `a` and `b` right now: it owns
/// one endpoint, and the other is its own or a trade partner's (active trade
/// pact or alliance).
#[must_use]
pub fn endpoints_serviceable(
    state: &GameState,
    owner: &FactionId,
    a: &SystemId,
    b: &SystemId,
) -> bool {
    let owner_of = |id: &SystemId| state.systems.get(id).and_then(|s| s.owner.as_ref());
    let (Some(owner_a), Some(owner_b)) = (owner_of(a), owner_of(b)) else {
        return false;
    };
    let ok = |o: &FactionId| o == owner || trade_partners(state, owner, o);
    (owner_a == owner || owner_b == owner) && ok(owner_a) && ok(owner_b)
}

/// Founds `route:{actor}:{lo}:{hi}` and emits [`PublicEvent::RouteEstablished`].
///
/// A no-op unless: the endpoints are two distinct known systems (joined by a
/// lane when a lane graph is given), serviceable by the actor
/// ([`endpoints_serviceable`]); the volume is in `(0, routes.maxVolume]`; at
/// least one resource is carried; the actor has no route between the pair
/// and a free route slot ([`capacity`]); and the setup cost is covered.
#[allow(
    clippy::too_many_arguments,
    reason = "one order plus the shared step context"
)]
pub fn establish(
    state: &mut GameState,
    actor: &FactionId,
    a: &SystemId,
    b: &SystemId,
    kind: RouteKind,
    resources: &[PhysicalResource],
    volume: f64,
    tick: i64,
    network: &LaneNetwork,
    profile: &BalanceProfile,
    ledger: &mut SpendLedger,
    events: &mut Vec<PublicEvent>,
) {
    let Some(faction) = state.factions.get(actor) else {
        return;
    };
    if a == b || !volume.is_finite() || volume <= 0.0 || volume > profile.routes.max_volume {
        return;
    }
    let mut cargo: Vec<PhysicalResource> = Vec::new();
    for r in resources {
        if !cargo.contains(r) {
            cargo.push(*r);
        }
    }
    if cargo.is_empty() || !endpoints_serviceable(state, actor, a, b) {
        return;
    }
    if !network.is_empty() && !network.adjacent(a, b) {
        return;
    }
    let Some(id) = route_id(actor, a, b) else {
        return;
    };
    if state.routes.contains_key(&id)
        || owned_count(state, actor) >= capacity(state, actor, profile)
    {
        return;
    }
    let cost = setup_cost(volume, profile);
    if !jmath::is_zero_bundle(cost) && !ledger.try_escrow(actor, faction.stockpiles, cost) {
        return;
    }
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    state.routes.insert(
        id.clone(),
        Route {
            id,
            owner: actor.clone(),
            system_a: lo.clone(),
            system_b: hi.clone(),
            kind,
            resources: cargo,
            volume,
            status: RouteStatus::Active,
        },
    );
    events.push(PublicEvent::RouteEstablished {
        owner: actor.clone(),
        endpoint: a.clone(),
        tick,
    });
}

/// True iff a fleet of a faction at war with `owner` is in strike range of
/// either endpoint of `route`.
#[must_use]
pub fn blockade_sustained(state: &GameState, network: &LaneNetwork, route: &Route) -> bool {
    state.fleets.values().any(|fleet| {
        fleet.ships.iter().any(|s| s.count > 0)
            && state.at_war(&fleet.owner, &route.owner)
            && (in_strike_range(network, fleet, &route.system_a)
                || in_strike_range(network, fleet, &route.system_b))
    })
}

/// The start-of-interdiction sweep, in route-id order:
///
/// * a route whose owner is gone or owns neither endpoint is removed;
/// * a route that is not serviceable ([`endpoints_serviceable`]) is
///   `SUSPENDED`; a suspended route that is serviceable again is `ACTIVE`;
/// * a `BLOCKADED` route no hostile fleet sustains
///   ([`blockade_sustained`]) is `ACTIVE` again.
pub fn refresh(state: &mut GameState, network: &LaneNetwork) {
    let ids: Vec<RouteId> = state.routes.keys().cloned().collect();
    for id in ids {
        let Some(route) = state.routes.get(&id) else {
            continue;
        };
        let owns = |sid: &SystemId| {
            state
                .systems
                .get(sid)
                .is_some_and(|s| s.is_owned_by(&route.owner))
        };
        if !state.factions.contains_key(&route.owner)
            || !(owns(&route.system_a) || owns(&route.system_b))
        {
            state.routes.remove(&id);
            continue;
        }
        let serviceable =
            endpoints_serviceable(state, &route.owner, &route.system_a, &route.system_b);
        let status = match route.status {
            _ if !serviceable => RouteStatus::Suspended,
            RouteStatus::Suspended => RouteStatus::Active,
            RouteStatus::Blockaded if !blockade_sustained(state, network, route) => {
                RouteStatus::Active
            }
            other => other,
        };
        if status != route.status
            && let Some(route) = state.routes.get_mut(&id)
        {
            route.status = status;
        }
    }
}

/// Marks `route` blockaded by `blockader`, emitting
/// [`PublicEvent::RouteBlockaded`] when it was running freely. The actor's own
/// and suspended routes are left alone.
pub fn blockade(
    state: &mut GameState,
    blockader: &FactionId,
    route: &RouteId,
    tick: i64,
    events: &mut Vec<PublicEvent>,
) {
    let Some(route) = state.routes.get_mut(route) else {
        return;
    };
    if route.owner == *blockader || route.status == RouteStatus::Suspended {
        return;
    }
    if route.status == RouteStatus::Active {
        events.push(PublicEvent::RouteBlockaded {
            blockader: blockader.clone(),
            victim: route.owner.clone(),
            endpoint: route.system_a.clone(),
            tick,
        });
    }
    route.status = RouteStatus::Blockaded;
}

/// The share of its volume a route moves in its current status: all of it
/// when active, `1 - market.blockadeThroughputFactor` when blockaded, none
/// when suspended.
#[must_use]
pub fn throughput(route: &Route, profile: &BalanceProfile) -> f64 {
    match route.status {
        RouteStatus::Active => route.volume,
        RouteStatus::Blockaded => route.volume * (1.0 - profile.market.blockade_throughput_factor),
        RouteStatus::Suspended => 0.0,
    }
}

/// What `route` mints for its owner this tick:
/// `throughput x routes.yieldPerVolume`, split evenly over the resources it
/// carries.
#[must_use]
pub fn income(route: &Route, profile: &BalanceProfile) -> ResourceBundle {
    let total = throughput(route, profile) * profile.routes.yield_per_volume;
    if route.resources.is_empty() || !total.is_finite() || total <= 0.0 {
        return ResourceBundle::ZERO;
    }
    let each = total / jmath::len_to_f64(route.resources.len());
    let mut out = ResourceBundle::ZERO;
    for resource in &route.resources {
        match resource {
            PhysicalResource::Energy => out.energy += each,
            PhysicalResource::Minerals => out.minerals += each,
            PhysicalResource::Food => out.food += each,
            PhysicalResource::Tech => out.tech += each,
        }
    }
    out
}

/// The start-of-production payout, in route-id order. A working (active or
/// blockaded) route credits [`income`] to its owner and
/// `routes.partnerShare` of it to the other endpoint's owner when that is a
/// different faction, and charges the owner `routes.upkeepPerVolume x volume`.
/// A suspended route neither earns nor costs.
pub fn pay(state: &GameState, profile: &BalanceProfile, ledger: &mut SpendLedger) {
    let cfg = &profile.routes;
    for route in state.routes.values() {
        if route.status == RouteStatus::Suspended || !state.factions.contains_key(&route.owner) {
            continue;
        }
        let earned = income(route, profile);
        if !jmath::is_zero_bundle(earned) {
            ledger.credit(&route.owner, earned);
            let partner = [&route.system_a, &route.system_b]
                .into_iter()
                .filter_map(|sid| state.systems.get(sid).and_then(|s| s.owner.as_ref()))
                .find(|o| **o != route.owner);
            if let Some(partner) = partner
                && cfg.partner_share > 0.0
                && state.factions.contains_key(partner)
            {
                ledger.credit(partner, earned.scale(cfg.partner_share));
            }
        }
        let upkeep = cfg.upkeep_per_volume.scale(route.volume);
        if !jmath::is_zero_bundle(upkeep) {
            ledger.escrow(&route.owner, upkeep);
        }
    }
}
