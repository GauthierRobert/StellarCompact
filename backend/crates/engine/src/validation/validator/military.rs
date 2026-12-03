//! Rules of the hostile actions: declaring war, attacking, blockading, raiding
//! and espionage.
//!
//! A kinetic action against an owned target needs two things: no active treaty
//! that forbids hostility between the two factions, and a declared war. The
//! absence of a treaty is not enough: peace without a treaty is still peace.
//! Unowned targets are exempt from both.

use crate::action::{Action, AttackTarget, BlockadeTarget, EspionageOperation};
use crate::resolve::combat::kinetic_action_in_range;
use crate::state::{
    FactionId, Fleet, FleetId, GameState, RouteId, Treaty, TreatyStatus, TreatyType,
};

use super::{Ctx, counterparty, describe, reject};
use crate::validation::{RejectionReason, ValidationResult};

/// The first active treaty (in id order) between `a` and `b` that forbids
/// hostile action, if any. The treaty ledger is public.
fn binding_peace_treaty<'a>(
    state: &'a GameState,
    a: &FactionId,
    b: &FactionId,
) -> Option<&'a Treaty> {
    state.treaties.values().find(|treaty| {
        treaty.status == TreatyStatus::Active
            && matches!(
                treaty.treaty_type,
                TreatyType::NonAggression | TreatyType::Alliance | TreatyType::Ceasefire
            )
            && treaty.parties.contains(a)
            && treaty.parties.contains(b)
    })
}

fn treaty_forbids(treaty: &Treaty, what: &str) -> ValidationResult {
    ValidationResult::reject_treaty(
        RejectionReason::TreatyForbids,
        treaty.id.clone(),
        format!(
            "Treaty {} ({}) forbids {what}",
            treaty.id, treaty.treaty_type
        ),
    )
}

/// The actor's own fleet `id`, or the single not-owned-or-unknown rejection
/// worded with `verb` ("attack with", ...).
fn own_fleet<'a>(ctx: &Ctx<'a>, id: &FleetId, verb: &str) -> Result<&'a Fleet, ValidationResult> {
    super::own_fleet(ctx, id).ok_or_else(|| super::not_your_fleet(id, verb))
}

pub(super) fn declare_war(ctx: &Ctx<'_>, target: &FactionId) -> ValidationResult {
    if let Err(rejected) =
        counterparty(ctx, target, "Cannot declare war on yourself.", "war target")
    {
        return rejected;
    }
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, target) {
        return treaty_forbids(
            treaty,
            &format!("declaring war on {target}; break it first."),
        );
    }
    if ctx.state.at_war(ctx.actor, target) {
        return reject(
            RejectionReason::NotAtPeace,
            format!("You are already at war with {target}."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn attack(ctx: &Ctx<'_>, fleet: &FleetId, target: &AttackTarget) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "attack with") {
        return rejected;
    }
    let target_owner = match target {
        AttackTarget::System { system } => match ctx.state.systems.get(system) {
            Some(found) => found.owner.as_ref(),
            None => {
                return reject(
                    RejectionReason::TargetUnknown,
                    format!("Attack target system {system} is unknown."),
                );
            }
        },
        // A rival fleet is hidden state: one that does not exist and one that is
        // out of the attacking fleet's reach get the same answer, and nothing
        // about the target (its owner, the treaty or war with it) is revealed
        // before the fleet is in range. The actor's own fleets are no secret.
        AttackTarget::Fleet { fleet: target } => match ctx.state.fleets.get(target) {
            Some(found)
                if found.owner == *ctx.actor
                    || kinetic_action_in_range(
                        ctx.state,
                        ctx.network,
                        &Action::Attack {
                            fleet: fleet.clone(),
                            target: AttackTarget::Fleet {
                                fleet: target.clone(),
                            },
                        },
                    ) =>
            {
                Some(&found.owner)
            }
            _ => {
                return reject(
                    RejectionReason::TargetUnknown,
                    format!(
                        "No fleet {target} is within reach of fleet {fleet}: a fleet can only \
                         be attacked where your fleet is parked or one lane hop from it."
                    ),
                );
            }
        },
    };
    if let Some(owner) = target_owner
        && owner == ctx.actor
    {
        return reject(
            RejectionReason::SelfTarget,
            "Cannot attack your own forces.".to_owned(),
        );
    }
    let ranged = in_range(
        ctx,
        fleet,
        &Action::Attack {
            fleet: fleet.clone(),
            target: target.clone(),
        },
    );
    let Some(owner) = target_owner else {
        return ranged.map_or_else(|rejected| rejected, |()| ValidationResult::Valid);
    };
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, owner) {
        return treaty_forbids(treaty, &format!("attacking {owner}; break it first."));
    }
    if !ctx.state.at_war(ctx.actor, owner) {
        return reject(
            RejectionReason::NotAtWar,
            format!("You are not at war with {owner}; declare war before attacking its forces."),
        );
    }
    ranged.map_or_else(|rejected| rejected, |()| ValidationResult::Valid)
}

pub(super) fn blockade(
    ctx: &Ctx<'_>,
    fleet: &FleetId,
    target: &BlockadeTarget,
) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "blockade with") {
        return rejected;
    }
    let target_owner = match target {
        BlockadeTarget::Route { route } => match ctx.state.routes.get(route) {
            Some(found) => Some(&found.owner),
            None => {
                return reject(
                    RejectionReason::TargetUnknown,
                    format!("Blockade target route {route} is unknown."),
                );
            }
        },
        BlockadeTarget::System { system } => match ctx.state.systems.get(system) {
            Some(found) => found.owner.as_ref(),
            None => {
                return reject(
                    RejectionReason::TargetUnknown,
                    format!("Blockade target system {system} is unknown."),
                );
            }
        },
    };
    if let Some(owner) = target_owner
        && owner == ctx.actor
    {
        return reject(
            RejectionReason::SelfTarget,
            "Cannot blockade your own route or system.".to_owned(),
        );
    }
    let ranged = in_range(
        ctx,
        fleet,
        &Action::Blockade {
            fleet: fleet.clone(),
            target: target.clone(),
        },
    );
    let Some(owner) = target_owner else {
        return ranged.map_or_else(|rejected| rejected, |()| ValidationResult::Valid);
    };
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, owner) {
        return treaty_forbids(treaty, &format!("blockading {owner}."));
    }
    if !ctx.state.at_war(ctx.actor, owner) {
        return reject(
            RejectionReason::NotAtWar,
            format!("You are not at war with {owner}; declare war before blockading its assets."),
        );
    }
    ranged.map_or_else(|rejected| rejected, |()| ValidationResult::Valid)
}

/// The range rule of every kinetic action (game-design 03 §C: "fleet in
/// range", "fleet positioned on the route/system"): with a lane graph, the
/// fleet must be parked at the target or one lane hop from it. Checked last, so
/// a strike that is illegal anyway keeps its diplomatic reason (`SELF_TARGET`,
/// `TREATY_FORBIDS`, `NOT_AT_WAR`).
fn in_range(ctx: &Ctx<'_>, fleet: &FleetId, action: &Action) -> Result<(), ValidationResult> {
    if kinetic_action_in_range(ctx.state, ctx.network, action) {
        Ok(())
    } else {
        Err(reject(
            RejectionReason::NotAdjacent,
            format!(
                "Fleet {fleet} is out of range; park it at the target or one lane hop from it \
                 first."
            ),
        ))
    }
}

/// A route always has an owner, so a raid always needs a war.
pub(super) fn raid(ctx: &Ctx<'_>, fleet: &FleetId, route_id: &RouteId) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "raid with") {
        return rejected;
    }
    let Some(route) = ctx.state.routes.get(route_id) else {
        return reject(
            RejectionReason::TargetUnknown,
            format!("Raid target route {route_id} is unknown."),
        );
    };
    let owner = &route.owner;
    if owner == ctx.actor {
        return reject(
            RejectionReason::SelfTarget,
            "Cannot raid your own route.".to_owned(),
        );
    }
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, owner) {
        return treaty_forbids(treaty, &format!("raiding {owner}."));
    }
    if !ctx.state.at_war(ctx.actor, owner) {
        return reject(
            RejectionReason::NotAtWar,
            format!("You are not at war with {owner}; declare war before raiding its route."),
        );
    }
    in_range(
        ctx,
        fleet,
        &Action::Raid {
            fleet: fleet.clone(),
            route_id: route_id.clone(),
        },
    )
    .map_or_else(|rejected| rejected, |()| ValidationResult::Valid)
}

/// Espionage is covert: no treaty or war gate. The operation's configured cost
/// is paid win or lose, so the actor must be able to afford it; and a `SCOUT`
/// of a faction whose intel the actor already holds would buy nothing.
pub(super) fn espionage(
    ctx: &Ctx<'_>,
    target: &FactionId,
    operation: EspionageOperation,
) -> ValidationResult {
    if let Err(rejected) = counterparty(
        ctx,
        target,
        "Cannot run espionage against yourself.",
        "espionage target",
    ) {
        return rejected;
    }
    if let Some(cost) = ctx.profile.espionage.cost.get(operation.config_key())
        && !ctx.faction.stockpiles.can_afford(*cost)
    {
        return reject(
            RejectionReason::InsufficientResources,
            format!(
                "Insufficient resources for a {operation} operation; need {}.",
                describe(*cost)
            ),
        );
    }
    if operation == EspionageOperation::Scout
        && ctx
            .state
            .factions
            .get(target)
            .is_some_and(|t| t.revealed_intel.contains(ctx.actor))
    {
        return reject(
            RejectionReason::AlreadyRevealed,
            format!("You already hold intel on {target}; scouting it again reveals nothing."),
        );
    }
    ValidationResult::Valid
}
