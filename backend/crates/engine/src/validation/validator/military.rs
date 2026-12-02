//! Rules of the hostile actions: declaring war, attacking, blockading, raiding
//! and espionage.
//!
//! A kinetic action against an owned target needs two things: no active treaty
//! that forbids hostility between the two factions, and a declared war. The
//! absence of a treaty is not enough: peace without a treaty is still peace.
//! Unowned targets are exempt from both.

use crate::action::{AttackTarget, BlockadeTarget};
use crate::state::{
    FactionId, Fleet, FleetId, GameState, RouteId, Treaty, TreatyStatus, TreatyType,
};

use super::{Ctx, counterparty, reject};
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

/// The actor's own fleet `id`. `role` ("Attacking", ...) and `verb`
/// ("attack with", ...) word the two rejections.
fn own_fleet<'a>(
    ctx: &Ctx<'a>,
    id: &FleetId,
    role: &str,
    verb: &str,
) -> Result<&'a Fleet, ValidationResult> {
    let Some(fleet) = ctx.state.fleets.get(id) else {
        return Err(reject(
            RejectionReason::TargetUnknown,
            format!("{role} fleet {id} does not exist."),
        ));
    };
    if fleet.owner != *ctx.actor {
        return Err(reject(
            RejectionReason::NotOwned,
            format!("Fleet {id} is not yours to {verb}."),
        ));
    }
    Ok(fleet)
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
    ValidationResult::Valid
}

pub(super) fn attack(ctx: &Ctx<'_>, fleet: &FleetId, target: &AttackTarget) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "Attacking", "attack with") {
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
        AttackTarget::Fleet { fleet: target } => match ctx.state.fleets.get(target) {
            Some(found) => Some(&found.owner),
            None => {
                return reject(
                    RejectionReason::TargetUnknown,
                    format!("Attack target fleet {target} is unknown."),
                );
            }
        },
    };
    let Some(owner) = target_owner else {
        return ValidationResult::Valid;
    };
    if owner == ctx.actor {
        return reject(
            RejectionReason::SelfTarget,
            "Cannot attack your own forces.".to_owned(),
        );
    }
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, owner) {
        return treaty_forbids(treaty, &format!("attacking {owner}; break it first."));
    }
    if !ctx.state.at_war(ctx.actor, owner) {
        return reject(
            RejectionReason::NotAtWar,
            format!("You are not at war with {owner}; declare war before attacking its forces."),
        );
    }
    ValidationResult::Valid
}

pub(super) fn blockade(
    ctx: &Ctx<'_>,
    fleet: &FleetId,
    target: &BlockadeTarget,
) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "Blockading", "blockade with") {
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
    let Some(owner) = target_owner else {
        return ValidationResult::Valid;
    };
    if owner == ctx.actor {
        return reject(
            RejectionReason::SelfTarget,
            "Cannot blockade your own route or system.".to_owned(),
        );
    }
    if let Some(treaty) = binding_peace_treaty(ctx.state, ctx.actor, owner) {
        return treaty_forbids(treaty, &format!("blockading {owner}."));
    }
    if !ctx.state.at_war(ctx.actor, owner) {
        return reject(
            RejectionReason::NotAtWar,
            format!("You are not at war with {owner}; declare war before blockading its assets."),
        );
    }
    ValidationResult::Valid
}

/// A route always has an owner, so a raid always needs a war.
pub(super) fn raid(ctx: &Ctx<'_>, fleet: &FleetId, route_id: &RouteId) -> ValidationResult {
    if let Err(rejected) = own_fleet(ctx, fleet, "Raiding", "raid with") {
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
    ValidationResult::Valid
}

/// Espionage is covert: no treaty or war gate.
pub(super) fn espionage(ctx: &Ctx<'_>, target: &FactionId) -> ValidationResult {
    match counterparty(
        ctx,
        target,
        "Cannot run espionage against yourself.",
        "espionage target",
    ) {
        Ok(()) => ValidationResult::Valid,
        Err(rejected) => rejected,
    }
}
