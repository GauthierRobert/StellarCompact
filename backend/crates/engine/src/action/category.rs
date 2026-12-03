//! Resolution categories of the action set.

use super::Action;

/// The resolution step an action belongs to. Declaration order **is** the fixed
/// resolution order (lowest resolves first): diplomatic state changes land
/// before anything kinetic, so a war declared this tick is in force for the
/// actions that follow. Within a category actions resolve by faction id, then
/// submission order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionCategory {
    /// Treaty/war state changes and enforced transfers (Tribute).
    DiplomaticState,
    /// Covert operations.
    Espionage,
    /// Fleet movement (and interception).
    Movement,
    /// Attacks.
    Combat,
    /// Blockades and raids.
    Interdiction,
    /// Construction, research, terraforming, exploration, colonisation, routes.
    Development,
    /// Trade offers and their answers.
    Trade,
    /// Non-binding communication (messages, demands).
    DiplomaticSoft,
    /// Nothing to resolve (Hold, unknown).
    None,
}

impl ActionCategory {
    /// Classifies an action. Exhaustive: a new variant fails to compile here
    /// until it is assigned a category.
    #[must_use]
    pub const fn of(action: &Action) -> Self {
        match action {
            Action::BreakTreaty { .. }
            | Action::AcceptTreaty { .. }
            | Action::DeclineTreaty { .. }
            | Action::ProposeTreaty { .. }
            | Action::DeclareWar { .. }
            | Action::Tribute { .. } => Self::DiplomaticState,
            Action::Espionage { .. } => Self::Espionage,
            Action::MoveFleet { .. } => Self::Movement,
            Action::Attack { .. } => Self::Combat,
            Action::Blockade { .. } | Action::Raid { .. } => Self::Interdiction,
            Action::Build { .. }
            | Action::Research { .. }
            | Action::Terraform { .. }
            | Action::BuildFleet { .. }
            | Action::Explore { .. }
            | Action::Colonize { .. }
            | Action::EstablishRoute { .. } => Self::Development,
            Action::ProposeTrade { .. }
            | Action::AcceptTrade { .. }
            | Action::DeclineTrade { .. }
            | Action::WithdrawTrade { .. }
            | Action::PlaceOrder { .. } => Self::Trade,
            Action::SendMessage { .. } | Action::DemandTribute { .. } => Self::DiplomaticSoft,
            Action::Hold {} | Action::Unknown { .. } => Self::None,
        }
    }

    /// Position in the resolution order (0 resolves first).
    #[must_use]
    pub const fn ordinal(self) -> usize {
        self as usize
    }
}
