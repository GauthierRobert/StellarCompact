//! The closed action set — the entire contract between a Sovereign and the engine.
//!
//! Every move an agent can make is exactly one [`Action`] variant. The enum is
//! closed: the validator and resolver `match` on it exhaustively, so adding a
//! variant is a compile error until every site handles it.
//!
//! # Wire format
//! An action is a JSON object tagged by `type` (the variant name) with camelCase
//! fields: `{"type":"Build","planet":"p1","slot":2,"buildingType":"MINE"}`.
//! Unknown fields on a known variant are rejected.
//!
//! # Untrusted boundary
//! `Action` is the shape of raw agent output. Variants carry only typed ids,
//! enums and resource bundles an agent may name — never engine-internal state.
//! Only *shape* is enforced here ([`Action::validate_shape`], run on every
//! deserialisation); whether an id exists, is owned or affordable is the
//! validator's job.
//!
//! # Forward compatibility
//! A newer agent may emit a variant this engine does not know. An object whose
//! `type` is missing or unrecognised deserialises to the inert
//! [`Action::Unknown`] sentinel instead of failing, so one future action cannot
//! abort parsing of a whole [`AgentResponse`]. The sentinel captures only the
//! offending type label (every other field is dropped) and is always rejected by
//! the validator, so it degrades to a Hold.

mod category;
mod response;
mod targets;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::compat::is_blank;
use crate::hash::{Canonical, RecordWriter};
use crate::macros::java_enum;
use crate::state::{
    BuildingType, FactionId, FleetId, MarketOrderId, MarketSide, PhysicalResource, PlanetId,
    ResourceBundle, RouteId, RouteKind, SystemId, TechId, TreatyId, TreatyType,
};

pub use category::ActionCategory;
pub use response::{AgentResponse, Message};
pub use targets::{AttackTarget, BlockadeTarget};

java_enum! {
    /// The covert operations an `Espionage` action can run. Odds, costs and
    /// effect magnitudes are config, keyed by [`EspionageOperation::config_key`].
    pub enum EspionageOperation as "EspionageOperation" {
        /// Reveal the target's hidden details to the actor.
        Scout => "SCOUT",
        /// Steal a fraction of the target's resources.
        StealIntel => "STEAL_INTEL",
        /// Damage the target's infrastructure.
        Sabotage => "SABOTAGE",
        /// Lower loyalty/population in a target system.
        InciteUnrest => "INCITE_UNREST",
    }
}

impl EspionageOperation {
    /// Key under which this operation's tunables appear in the balance profile.
    #[must_use]
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Scout => "scout",
            Self::StealIntel => "stealIntel",
            Self::Sabotage => "sabotage",
            Self::InciteUnrest => "inciteUnrest",
        }
    }
}

/// An action payload is malformed in a way its types cannot express.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ActionShapeError(&'static str);

/// Label carried by [`Action::Unknown`] when the wire `type` was missing, blank
/// or not a string.
pub const UNKNOWN_TYPE_LABEL: &str = "<unknown>";

/// One move by a Sovereign. See the [module docs](self) for the wire format.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    remote = "Self",
    tag = "type",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Action {
    /// Reveal a system adjacent to the actor's territory or fleets.
    Explore {
        /// System to reveal.
        target_system: SystemId,
    },
    /// Settle a planet using a fleet stationed at its system.
    Colonize {
        /// Planet to settle.
        planet: PlanetId,
        /// Delivering fleet.
        via_fleet: FleetId,
    },
    /// Queue a building in a planet slot.
    Build {
        /// Planet to build on.
        planet: PlanetId,
        /// Slot index (`>= 0`).
        #[serde(default)]
        slot: i32,
        /// What to build.
        building_type: BuildingType,
    },
    /// Start or continue researching a tech node.
    Research {
        /// Node to research.
        tech_id: TechId,
    },
    /// Advance a planet one step along the terraform chain.
    Terraform {
        /// Planet to terraform.
        planet: PlanetId,
    },
    /// Build a ship of `ship_spec` at a system with a shipyard.
    BuildFleet {
        /// System to build at.
        system: SystemId,
        /// Ship archetype key (non-blank).
        ship_spec: String,
    },
    /// Send a fleet along a lane path. `path` lists the hops after the fleet's
    /// current location; `destination` is its final entry.
    MoveFleet {
        /// Fleet to move.
        fleet: FleetId,
        /// Ordered systems to traverse (excluding the origin).
        path: Vec<SystemId>,
        /// Final destination.
        destination: SystemId,
    },
    /// Establish a route between two systems.
    EstablishRoute {
        /// One endpoint.
        system_a: SystemId,
        /// The other endpoint.
        system_b: SystemId,
        /// Route kind.
        kind: RouteKind,
        /// Resources hauled.
        resources: Vec<PhysicalResource>,
        /// Per-tick throughput (`>= 0`).
        #[serde(default)]
        volume: f64,
    },
    /// Send free text to another faction (non-binding).
    SendMessage {
        /// Recipient.
        to: FactionId,
        /// Message text.
        text: String,
    },
    /// Offer a directed trade to another faction.
    ProposeTrade {
        /// Addressee.
        to: FactionId,
        /// What the proposer gives.
        give: ResourceBundle,
        /// What the proposer receives.
        receive: ResourceBundle,
        /// Ticks until the offer expires (config default when absent).
        #[serde(default)]
        expires_in: Option<i32>,
    },
    /// Accept a directed trade offer addressed to the actor.
    AcceptTrade {
        /// Offer to accept.
        offer_id: MarketOrderId,
    },
    /// Decline a directed trade offer addressed to the actor.
    DeclineTrade {
        /// Offer to decline.
        offer_id: MarketOrderId,
    },
    /// Withdraw one of the actor's own offers.
    WithdrawTrade {
        /// Offer to withdraw.
        offer_id: MarketOrderId,
    },
    /// Propose a treaty to another faction.
    ProposeTreaty {
        /// Addressee.
        to: FactionId,
        /// Treaty type.
        treaty_type: TreatyType,
        /// Type-specific terms.
        terms: BTreeMap<String, String>,
        /// Duration in ticks (config default when absent).
        #[serde(default)]
        duration: Option<i32>,
    },
    /// Accept a proposed treaty.
    AcceptTreaty {
        /// Treaty to accept.
        treaty_id: TreatyId,
    },
    /// Decline a proposed treaty (no penalty).
    DeclineTreaty {
        /// Treaty to decline.
        treaty_id: TreatyId,
    },
    /// Break an active treaty (public, reputation-penalised).
    BreakTreaty {
        /// Treaty to break.
        treaty_id: TreatyId,
    },
    /// Transfer resources to another faction (engine-enforced).
    Tribute {
        /// Recipient.
        to: FactionId,
        /// Resources transferred.
        resources: ResourceBundle,
    },
    /// Demand tribute from another faction (a non-binding ultimatum).
    DemandTribute {
        /// Faction the demand is addressed to.
        from: FactionId,
        /// Resources demanded.
        resources: ResourceBundle,
        /// The stated consequence of refusal.
        #[serde(default)]
        or_else: Option<String>,
    },
    /// Declare war on another faction.
    DeclareWar {
        /// Faction to declare war on.
        target: FactionId,
    },
    /// Attack a system or a fleet.
    Attack {
        /// Attacking fleet.
        fleet: FleetId,
        /// What to attack.
        target: AttackTarget,
    },
    /// Blockade a route or a system.
    Blockade {
        /// Blockading fleet.
        fleet: FleetId,
        /// What to blockade.
        target: BlockadeTarget,
    },
    /// Raid a route for its shipments.
    Raid {
        /// Raiding fleet.
        fleet: FleetId,
        /// Route to raid.
        route_id: RouteId,
    },
    /// Run a covert operation against another faction.
    Espionage {
        /// Faction targeted.
        target: FactionId,
        /// Operation to run.
        operation_type: EspionageOperation,
    },
    /// Place an anonymous limit order on a market hub's order book.
    PlaceOrder {
        /// System whose market hub books the order.
        hub: SystemId,
        /// Buy or sell.
        side: MarketSide,
        /// Resource traded (not the market currency).
        resource: PhysicalResource,
        /// Units to trade (`> 0`).
        #[serde(default)]
        quantity: f64,
        /// Limit price per unit, in the market currency (`>= 0`).
        #[serde(default)]
        price: f64,
        /// Ticks until the order expires (config default when absent).
        #[serde(default)]
        expires_in: Option<i32>,
    },
    /// The explicit no-op.
    Hold {},
    /// Forward-compatibility sentinel: an action whose wire `type` this engine
    /// does not know. Inert — the validator always rejects it.
    #[serde(skip)]
    Unknown {
        /// The unrecognised type label (diagnostic only), or
        /// [`UNKNOWN_TYPE_LABEL`].
        type_name: String,
    },
}

impl Action {
    /// The wire `type` names of the 26 known variants, in declaration order.
    pub const KNOWN_TYPES: [&'static str; 26] = [
        "Explore",
        "Colonize",
        "Build",
        "Research",
        "Terraform",
        "BuildFleet",
        "MoveFleet",
        "EstablishRoute",
        "SendMessage",
        "ProposeTrade",
        "AcceptTrade",
        "DeclineTrade",
        "WithdrawTrade",
        "ProposeTreaty",
        "AcceptTreaty",
        "DeclineTreaty",
        "BreakTreaty",
        "Tribute",
        "DemandTribute",
        "DeclareWar",
        "Attack",
        "Blockade",
        "Raid",
        "Espionage",
        "PlaceOrder",
        "Hold",
    ];

    /// The explicit no-op.
    #[must_use]
    pub const fn hold() -> Self {
        Self::Hold {}
    }

    /// The forward-compat sentinel for an unrecognised wire type. A blank label
    /// is normalised to [`UNKNOWN_TYPE_LABEL`].
    #[must_use]
    pub fn unknown(type_name: impl Into<String>) -> Self {
        let type_name = type_name.into();
        Self::Unknown {
            type_name: if is_blank(&type_name) {
                UNKNOWN_TYPE_LABEL.to_owned()
            } else {
                type_name
            },
        }
    }

    /// The wire discriminator of this action (for [`Action::Unknown`], the
    /// captured label).
    #[must_use]
    pub fn type_name(&self) -> &str {
        match self {
            Self::Explore { .. } => "Explore",
            Self::Colonize { .. } => "Colonize",
            Self::Build { .. } => "Build",
            Self::Research { .. } => "Research",
            Self::Terraform { .. } => "Terraform",
            Self::BuildFleet { .. } => "BuildFleet",
            Self::MoveFleet { .. } => "MoveFleet",
            Self::EstablishRoute { .. } => "EstablishRoute",
            Self::SendMessage { .. } => "SendMessage",
            Self::ProposeTrade { .. } => "ProposeTrade",
            Self::AcceptTrade { .. } => "AcceptTrade",
            Self::DeclineTrade { .. } => "DeclineTrade",
            Self::WithdrawTrade { .. } => "WithdrawTrade",
            Self::ProposeTreaty { .. } => "ProposeTreaty",
            Self::AcceptTreaty { .. } => "AcceptTreaty",
            Self::DeclineTreaty { .. } => "DeclineTreaty",
            Self::BreakTreaty { .. } => "BreakTreaty",
            Self::Tribute { .. } => "Tribute",
            Self::DemandTribute { .. } => "DemandTribute",
            Self::DeclareWar { .. } => "DeclareWar",
            Self::Attack { .. } => "Attack",
            Self::Blockade { .. } => "Blockade",
            Self::Raid { .. } => "Raid",
            Self::Espionage { .. } => "Espionage",
            Self::PlaceOrder { .. } => "PlaceOrder",
            Self::Hold {} => "Hold",
            Self::Unknown { type_name } => type_name,
        }
    }

    /// The resolution category of this action.
    #[must_use]
    pub fn category(&self) -> ActionCategory {
        ActionCategory::of(self)
    }

    /// Checks the shape rules the types cannot express: a non-negative build
    /// slot, a non-blank ship spec, a non-negative route volume.
    ///
    /// # Errors
    /// [`ActionShapeError`] naming the offending field.
    pub fn validate_shape(&self) -> Result<(), ActionShapeError> {
        match self {
            Self::Build { slot, .. } if *slot < 0 => {
                Err(ActionShapeError("Build.slot must be >= 0"))
            }
            Self::BuildFleet { ship_spec, .. } if is_blank(ship_spec) => {
                Err(ActionShapeError("BuildFleet.shipSpec must be non-blank"))
            }
            Self::EstablishRoute { volume, .. } if *volume < 0.0 => {
                Err(ActionShapeError("EstablishRoute.volume must be >= 0"))
            }
            Self::PlaceOrder { quantity, .. } if *quantity < 0.0 => {
                Err(ActionShapeError("PlaceOrder.quantity must be >= 0"))
            }
            Self::PlaceOrder { price, .. } if *price < 0.0 => {
                Err(ActionShapeError("PlaceOrder.price must be >= 0"))
            }
            _ => Ok(()),
        }
    }
}

impl Serialize for Action {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Self::Unknown { type_name } = self {
            use serde::ser::SerializeMap;
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry("type", type_name)?;
            return map.end();
        }
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        // Buffer the object so the discriminator can be inspected wherever it
        // appears, and so an unknown variant can be swallowed whole.
        let value = serde_json::Value::deserialize(deserializer)?;
        let Some(object) = value.as_object() else {
            return Err(D::Error::custom("an action must be a JSON object"));
        };
        let label = object.get("type").and_then(serde_json::Value::as_str);
        match label {
            Some(name) if Self::KNOWN_TYPES.contains(&name) => {
                let action = Self::deserialize(value).map_err(D::Error::custom)?;
                action.validate_shape().map_err(D::Error::custom)?;
                Ok(action)
            }
            other => Ok(Self::unknown(other.unwrap_or(UNKNOWN_TYPE_LABEL))),
        }
    }
}

impl Canonical for Action {
    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::Explore { target_system } => RecordWriter::new(out, "Explore")
                .field("targetSystem", target_system)
                .finish(),
            Self::Colonize { planet, via_fleet } => RecordWriter::new(out, "Colonize")
                .field("planet", planet)
                .field("viaFleet", via_fleet)
                .finish(),
            Self::Build {
                planet,
                slot,
                building_type,
            } => RecordWriter::new(out, "Build")
                .field("planet", planet)
                .field("slot", slot)
                .field("buildingType", building_type)
                .finish(),
            Self::Research { tech_id } => RecordWriter::new(out, "Research")
                .field("techId", tech_id)
                .finish(),
            Self::Terraform { planet } => RecordWriter::new(out, "Terraform")
                .field("planet", planet)
                .finish(),
            Self::BuildFleet { system, ship_spec } => RecordWriter::new(out, "BuildFleet")
                .field("system", system)
                .field("shipSpec", ship_spec)
                .finish(),
            Self::MoveFleet {
                fleet,
                path,
                destination,
            } => RecordWriter::new(out, "MoveFleet")
                .field("fleet", fleet)
                .field("path", path)
                .field("destination", destination)
                .finish(),
            Self::EstablishRoute {
                system_a,
                system_b,
                kind,
                resources,
                volume,
            } => RecordWriter::new(out, "EstablishRoute")
                .field("systemA", system_a)
                .field("systemB", system_b)
                .field("kind", kind)
                .field("resources", resources)
                .field("volume", volume)
                .finish(),
            Self::SendMessage { to, text } => RecordWriter::new(out, "SendMessage")
                .field("to", to)
                .field("text", text)
                .finish(),
            Self::ProposeTrade {
                to,
                give,
                receive,
                expires_in,
            } => RecordWriter::new(out, "ProposeTrade")
                .field("to", to)
                .field("give", give)
                .field("receive", receive)
                .field("expiresIn", expires_in)
                .finish(),
            Self::AcceptTrade { offer_id } => RecordWriter::new(out, "AcceptTrade")
                .field("offerId", offer_id)
                .finish(),
            Self::DeclineTrade { offer_id } => RecordWriter::new(out, "DeclineTrade")
                .field("offerId", offer_id)
                .finish(),
            Self::WithdrawTrade { offer_id } => RecordWriter::new(out, "WithdrawTrade")
                .field("offerId", offer_id)
                .finish(),
            Self::ProposeTreaty {
                to,
                treaty_type,
                terms,
                duration,
            } => RecordWriter::new(out, "ProposeTreaty")
                .field("to", to)
                .field("treatyType", treaty_type)
                .field("terms", terms)
                .field("duration", duration)
                .finish(),
            Self::AcceptTreaty { treaty_id } => RecordWriter::new(out, "AcceptTreaty")
                .field("treatyId", treaty_id)
                .finish(),
            Self::DeclineTreaty { treaty_id } => RecordWriter::new(out, "DeclineTreaty")
                .field("treatyId", treaty_id)
                .finish(),
            Self::BreakTreaty { treaty_id } => RecordWriter::new(out, "BreakTreaty")
                .field("treatyId", treaty_id)
                .finish(),
            Self::Tribute { to, resources } => RecordWriter::new(out, "Tribute")
                .field("to", to)
                .field("resources", resources)
                .finish(),
            Self::DemandTribute {
                from,
                resources,
                or_else,
            } => RecordWriter::new(out, "DemandTribute")
                .field("from", from)
                .field("resources", resources)
                .field("orElse", or_else)
                .finish(),
            Self::DeclareWar { target } => RecordWriter::new(out, "DeclareWar")
                .field("target", target)
                .finish(),
            Self::Attack { fleet, target } => RecordWriter::new(out, "Attack")
                .field("fleet", fleet)
                .field("target", target)
                .finish(),
            Self::Blockade { fleet, target } => RecordWriter::new(out, "Blockade")
                .field("fleet", fleet)
                .field("target", target)
                .finish(),
            Self::Raid { fleet, route_id } => RecordWriter::new(out, "Raid")
                .field("fleet", fleet)
                .field("routeId", route_id)
                .finish(),
            Self::Espionage {
                target,
                operation_type,
            } => RecordWriter::new(out, "Espionage")
                .field("target", target)
                .field("operationType", operation_type)
                .finish(),
            Self::PlaceOrder {
                hub,
                side,
                resource,
                quantity,
                price,
                expires_in,
            } => RecordWriter::new(out, "PlaceOrder")
                .field("hub", hub)
                .field("side", side)
                .field("resource", resource)
                .field("quantity", quantity)
                .field("price", price)
                .field("expiresIn", expires_in)
                .finish(),
            Self::Hold {} => RecordWriter::new(out, "Hold").finish(),
            Self::Unknown { type_name } => RecordWriter::new(out, "UnknownAction")
                .field("type", type_name)
                .finish(),
        }
    }
}
