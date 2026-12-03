//! The tech gates: research prerequisites and tech-locked capabilities. The
//! tree itself (edges and what each node unlocks) is balance-profile data.

use crate::config::BalanceProfile;
use crate::state::{Faction, TechStatus};

/// True iff `faction` has the tech named `tech_key` unlocked.
fn is_unlocked(faction: &Faction, tech_key: &str) -> bool {
    faction
        .tech_progress
        .iter()
        .any(|(id, progress)| id.as_str() == tech_key && progress.status == TechStatus::Unlocked)
}

/// True iff every prerequisite of `tech_key` is unlocked. A node with no
/// configured prerequisites is a root.
pub(super) fn prerequisites_met(
    faction: &Faction,
    tech_key: &str,
    profile: &BalanceProfile,
) -> bool {
    profile.tech.prereqs.get(tech_key).is_none_or(|prereqs| {
        prereqs
            .iter()
            .all(|required| is_unlocked(faction, required))
    })
}

/// The not-yet-unlocked prerequisites of `tech_key`, comma-separated in
/// configured order (`(none)` when there are none).
pub(super) fn missing_prerequisites(
    faction: &Faction,
    tech_key: &str,
    profile: &BalanceProfile,
) -> String {
    let missing: Vec<&str> = profile
        .tech
        .prereqs
        .get(tech_key)
        .into_iter()
        .flatten()
        .map(String::as_str)
        .filter(|required| !is_unlocked(faction, required))
        .collect();
    if missing.is_empty() {
        "(none)".to_owned()
    } else {
        missing.join(", ")
    }
}

/// The tech that gates `capability` (a building key or ship spec), if any.
pub(super) fn gating_tech<'a>(capability: &str, profile: &'a BalanceProfile) -> Option<&'a str> {
    profile
        .tech
        .unlocks
        .iter()
        .find(|(_, unlocked)| unlocked.iter().any(|c| c == capability))
        .map(|(tech, _)| tech.as_str())
}

/// The tech `faction` still has to unlock before it may use `capability`
/// (`None` when the capability is ungated or its gate is unlocked).
pub(super) fn locked_behind<'a>(
    faction: &Faction,
    capability: &str,
    profile: &'a BalanceProfile,
) -> Option<&'a str> {
    gating_tech(capability, profile).filter(|gate| !is_unlocked(faction, gate))
}
