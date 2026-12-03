//! Public, common-knowledge events emitted while a tick resolves.

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};

use crate::hash::{Canonical, RecordWriter};
use crate::state::{FactionId, SystemId};

/// A galaxy-wide fact every spectator and every Sovereign may see.
///
/// Events are transient per-tick output: they are returned next to the new
/// snapshot, never stored inside it, so they cannot perturb the state hash. They
/// are emitted in the fixed resolution-step order, each step over its already
/// ordered action slice, so the same seed and action log reproduce the same
/// list in the same order.
///
/// # Wire form
/// The live stream and the persisted event log carry
/// `{ "type", "parties": [..], "systemId"?, "tick" }`:
///
/// * `type` — the variant name, see [`event_type`](Self::event_type);
/// * `parties` — faction ids, in the role order documented on each variant;
/// * `systemId` — present only when the event concerns a system;
/// * `tick` — the tick being resolved;
/// * `techId` — only on [`TechUnlocked`](Self::TechUnlocked).
///
/// `Serialize` writes exactly that object and `Deserialize` rebuilds the variant
/// from it, so a stored log round-trips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicEvent {
    /// A war began. Parties: `[declarer, target]`.
    WarDeclared {
        /// The faction that declared.
        declarer: FactionId,
        /// The faction declared upon.
        target: FactionId,
        /// Resolution tick.
        tick: i64,
    },
    /// A proposed treaty was accepted. Parties: the signatories.
    TreatySigned {
        /// The treaty's parties, proposer first.
        signatories: Vec<FactionId>,
        /// Resolution tick.
        tick: i64,
    },
    /// An active treaty was broken. Parties: the signatories.
    TreatyBroken {
        /// The treaty's parties, proposer first.
        signatories: Vec<FactionId>,
        /// Resolution tick.
        tick: i64,
    },
    /// An alliance treaty was accepted (emitted right after its
    /// [`TreatySigned`](Self::TreatySigned)). Parties: the allies.
    AllianceFormed {
        /// The treaty's parties, proposer first.
        signatories: Vec<FactionId>,
        /// Resolution tick.
        tick: i64,
    },
    /// A system changed hands by assault. Parties: `[newOwner]`.
    SystemCaptured {
        /// The capturing faction.
        new_owner: FactionId,
        /// The captured system.
        system: SystemId,
        /// Resolution tick.
        tick: i64,
    },
    /// A battle was fought. Parties: `[attacker, defender]`; the system is set
    /// for an assault on an owned system and absent for fleet engagements.
    BattleResolved {
        /// The attacking (or moving) side.
        attacker: FactionId,
        /// The defending (or intercepting) side.
        defender: FactionId,
        /// The assaulted system, if any.
        system: Option<SystemId>,
        /// Resolution tick.
        tick: i64,
    },
    /// A route was announced. Parties: `[owner]`; the system is the route's
    /// first endpoint.
    RouteEstablished {
        /// The route's owner.
        owner: FactionId,
        /// The route's first endpoint.
        endpoint: SystemId,
        /// Resolution tick.
        tick: i64,
    },
    /// A route's cargo was raided. Parties: `[raider, victim]`.
    RouteRaided {
        /// The raiding faction.
        raider: FactionId,
        /// The route's owner.
        victim: FactionId,
        /// Resolution tick.
        tick: i64,
    },
    /// A faction holds no system any more. Parties: `[faction]`.
    FactionEliminated {
        /// The eliminated faction.
        faction: FactionId,
        /// Resolution tick.
        tick: i64,
    },
    /// The active victory condition fired. Parties: `[winner]` (one event per
    /// member of a winning alliance).
    VictoryAchieved {
        /// A winning faction.
        winner: FactionId,
        /// Resolution tick.
        tick: i64,
    },
    /// A colony was founded. Parties: `[coloniser]`; the system hosts the planet.
    ColonyFounded {
        /// The colonising faction.
        coloniser: FactionId,
        /// The system hosting the colonised planet.
        system: SystemId,
        /// Resolution tick.
        tick: i64,
    },
    /// A faction revealed, for the first time, a system owned by another.
    /// Parties: `[discoverer, contacted]`.
    FirstContact {
        /// The exploring faction.
        discoverer: FactionId,
        /// The owner of the revealed system.
        contacted: FactionId,
        /// The revealed system.
        system: SystemId,
        /// Resolution tick.
        tick: i64,
    },
    /// A research project completed. Parties: `[faction]`.
    TechUnlocked {
        /// The researching faction.
        faction: FactionId,
        /// The unlocked tech node's key.
        tech_id: String,
        /// Resolution tick.
        tick: i64,
    },
    /// A hostile fleet's presence began choking a trade route.
    RouteBlockaded {
        /// The faction whose fleet blockades.
        blockader: FactionId,
        /// The route's owner.
        victim: FactionId,
        /// The route endpoint the blockader sits on (or next to).
        endpoint: SystemId,
        /// Tick it happened.
        tick: i64,
    },
    /// A directed trade offer was accepted and settled. The amounts stay
    /// private to the two parties.
    TradeCompleted {
        /// The faction that made the offer.
        proposer: FactionId,
        /// The faction that accepted it.
        acceptor: FactionId,
        /// Tick it happened.
        tick: i64,
    },
    /// A terraform step finished: a planet in `system` moved one rung up the
    /// habitability chain.
    PlanetTerraformed {
        /// The owner of the planet.
        faction: FactionId,
        /// The system hosting the planet.
        system: SystemId,
        /// Tick it happened.
        tick: i64,
    },
    /// A faction started the hold timer of the match's victory condition: it
    /// wins unless it loses the condition before the timer runs out.
    VictoryImminent {
        /// The faction holding the condition.
        leader: FactionId,
        /// Tick the hold began.
        tick: i64,
    },
}

impl PublicEvent {
    /// Every wire discriminator, in declaration order.
    pub const TYPES: [&'static str; 17] = [
        "WarDeclared",
        "TreatySigned",
        "TreatyBroken",
        "AllianceFormed",
        "SystemCaptured",
        "BattleResolved",
        "RouteEstablished",
        "RouteRaided",
        "FactionEliminated",
        "VictoryAchieved",
        "ColonyFounded",
        "FirstContact",
        "TechUnlocked",
        "RouteBlockaded",
        "TradeCompleted",
        "PlanetTerraformed",
        "VictoryImminent",
    ];

    /// The wire discriminator (`"WarDeclared"`, ...).
    #[must_use]
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::WarDeclared { .. } => "WarDeclared",
            Self::TreatySigned { .. } => "TreatySigned",
            Self::TreatyBroken { .. } => "TreatyBroken",
            Self::AllianceFormed { .. } => "AllianceFormed",
            Self::SystemCaptured { .. } => "SystemCaptured",
            Self::BattleResolved { .. } => "BattleResolved",
            Self::RouteEstablished { .. } => "RouteEstablished",
            Self::RouteRaided { .. } => "RouteRaided",
            Self::FactionEliminated { .. } => "FactionEliminated",
            Self::VictoryAchieved { .. } => "VictoryAchieved",
            Self::ColonyFounded { .. } => "ColonyFounded",
            Self::FirstContact { .. } => "FirstContact",
            Self::TechUnlocked { .. } => "TechUnlocked",
            Self::RouteBlockaded { .. } => "RouteBlockaded",
            Self::TradeCompleted { .. } => "TradeCompleted",
            Self::PlanetTerraformed { .. } => "PlanetTerraformed",
            Self::VictoryImminent { .. } => "VictoryImminent",
        }
    }

    /// The factions involved, in the role order documented on each variant.
    #[must_use]
    pub fn parties(&self) -> Vec<FactionId> {
        match self {
            Self::WarDeclared {
                declarer, target, ..
            } => vec![declarer.clone(), target.clone()],
            Self::TreatySigned { signatories, .. }
            | Self::TreatyBroken { signatories, .. }
            | Self::AllianceFormed { signatories, .. } => signatories.clone(),
            Self::SystemCaptured { new_owner, .. } => vec![new_owner.clone()],
            Self::BattleResolved {
                attacker, defender, ..
            } => vec![attacker.clone(), defender.clone()],
            Self::RouteEstablished { owner, .. } => vec![owner.clone()],
            Self::RouteRaided { raider, victim, .. } => vec![raider.clone(), victim.clone()],
            Self::FactionEliminated { faction, .. }
            | Self::TechUnlocked { faction, .. }
            | Self::PlanetTerraformed { faction, .. } => {
                vec![faction.clone()]
            }
            Self::RouteBlockaded {
                blockader, victim, ..
            } => vec![blockader.clone(), victim.clone()],
            Self::TradeCompleted {
                proposer, acceptor, ..
            } => vec![proposer.clone(), acceptor.clone()],
            Self::VictoryImminent { leader, .. } => vec![leader.clone()],
            Self::VictoryAchieved { winner, .. } => vec![winner.clone()],
            Self::ColonyFounded { coloniser, .. } => vec![coloniser.clone()],
            Self::FirstContact {
                discoverer,
                contacted,
                ..
            } => vec![discoverer.clone(), contacted.clone()],
        }
    }

    /// The system the event concerns, if any.
    #[must_use]
    pub const fn system_id(&self) -> Option<&SystemId> {
        match self {
            Self::SystemCaptured { system, .. }
            | Self::ColonyFounded { system, .. }
            | Self::PlanetTerraformed { system, .. }
            | Self::FirstContact { system, .. } => Some(system),
            Self::RouteEstablished { endpoint, .. } | Self::RouteBlockaded { endpoint, .. } => {
                Some(endpoint)
            }
            Self::BattleResolved { system, .. } => system.as_ref(),
            Self::WarDeclared { .. }
            | Self::TreatySigned { .. }
            | Self::TreatyBroken { .. }
            | Self::AllianceFormed { .. }
            | Self::RouteRaided { .. }
            | Self::FactionEliminated { .. }
            | Self::VictoryAchieved { .. }
            | Self::TradeCompleted { .. }
            | Self::VictoryImminent { .. }
            | Self::TechUnlocked { .. } => None,
        }
    }

    /// The tick the event was emitted in.
    #[must_use]
    pub const fn tick(&self) -> i64 {
        match self {
            Self::WarDeclared { tick, .. }
            | Self::TreatySigned { tick, .. }
            | Self::TreatyBroken { tick, .. }
            | Self::AllianceFormed { tick, .. }
            | Self::SystemCaptured { tick, .. }
            | Self::BattleResolved { tick, .. }
            | Self::RouteEstablished { tick, .. }
            | Self::RouteRaided { tick, .. }
            | Self::FactionEliminated { tick, .. }
            | Self::VictoryAchieved { tick, .. }
            | Self::ColonyFounded { tick, .. }
            | Self::FirstContact { tick, .. }
            | Self::RouteBlockaded { tick, .. }
            | Self::TradeCompleted { tick, .. }
            | Self::PlanetTerraformed { tick, .. }
            | Self::VictoryImminent { tick, .. }
            | Self::TechUnlocked { tick, .. } => *tick,
        }
    }

    /// The unlocked tech key of a [`TechUnlocked`](Self::TechUnlocked) event.
    #[must_use]
    pub fn tech_id(&self) -> Option<&str> {
        match self {
            Self::TechUnlocked { tech_id, .. } => Some(tech_id),
            Self::WarDeclared { .. }
            | Self::TreatySigned { .. }
            | Self::TreatyBroken { .. }
            | Self::AllianceFormed { .. }
            | Self::SystemCaptured { .. }
            | Self::BattleResolved { .. }
            | Self::RouteEstablished { .. }
            | Self::RouteRaided { .. }
            | Self::FactionEliminated { .. }
            | Self::VictoryAchieved { .. }
            | Self::ColonyFounded { .. }
            | Self::RouteBlockaded { .. }
            | Self::TradeCompleted { .. }
            | Self::PlanetTerraformed { .. }
            | Self::VictoryImminent { .. }
            | Self::FirstContact { .. } => None,
        }
    }
}

impl Serialize for PublicEvent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", self.event_type())?;
        map.serialize_entry("parties", &self.parties())?;
        if let Some(system) = self.system_id() {
            map.serialize_entry("systemId", system)?;
        }
        map.serialize_entry("tick", &self.tick())?;
        if let Some(tech_id) = self.tech_id() {
            map.serialize_entry("techId", tech_id)?;
        }
        map.end()
    }
}

/// The flat wire object, used to rebuild an event.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    parties: Vec<FactionId>,
    #[serde(default)]
    system_id: Option<SystemId>,
    #[serde(default)]
    tick: i64,
    #[serde(default)]
    tech_id: Option<String>,
}

impl<'de> Deserialize<'de> for PublicEvent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;

        let wire = Wire::deserialize(deserializer)?;
        let tick = wire.tick;
        let kind = wire.event_type.as_str();
        let mut parties = wire.parties.into_iter();
        let mut party = |role: &str| {
            parties
                .next()
                .ok_or_else(|| D::Error::custom(format!("{kind}: missing party '{role}'")))
        };
        let system = |system: Option<SystemId>| {
            system.ok_or_else(|| D::Error::custom(format!("{kind}: missing systemId")))
        };
        Ok(match kind {
            "WarDeclared" => Self::WarDeclared {
                declarer: party("declarer")?,
                target: party("target")?,
                tick,
            },
            "TreatySigned" => Self::TreatySigned {
                signatories: parties.collect(),
                tick,
            },
            "TreatyBroken" => Self::TreatyBroken {
                signatories: parties.collect(),
                tick,
            },
            "AllianceFormed" => Self::AllianceFormed {
                signatories: parties.collect(),
                tick,
            },
            "SystemCaptured" => Self::SystemCaptured {
                new_owner: party("newOwner")?,
                system: system(wire.system_id)?,
                tick,
            },
            "BattleResolved" => Self::BattleResolved {
                attacker: party("attacker")?,
                defender: party("defender")?,
                system: wire.system_id,
                tick,
            },
            "RouteEstablished" => Self::RouteEstablished {
                owner: party("owner")?,
                endpoint: system(wire.system_id)?,
                tick,
            },
            "RouteRaided" => Self::RouteRaided {
                raider: party("raider")?,
                victim: party("victim")?,
                tick,
            },
            "FactionEliminated" => Self::FactionEliminated {
                faction: party("faction")?,
                tick,
            },
            "VictoryAchieved" => Self::VictoryAchieved {
                winner: party("winner")?,
                tick,
            },
            "ColonyFounded" => Self::ColonyFounded {
                coloniser: party("coloniser")?,
                system: system(wire.system_id)?,
                tick,
            },
            "FirstContact" => Self::FirstContact {
                discoverer: party("discoverer")?,
                contacted: party("contacted")?,
                system: system(wire.system_id)?,
                tick,
            },
            "TechUnlocked" => Self::TechUnlocked {
                faction: party("faction")?,
                // Logs written before the field existed carry no tech id.
                tech_id: wire.tech_id.unwrap_or_default(),
                tick,
            },
            "RouteBlockaded" => Self::RouteBlockaded {
                blockader: party("blockader")?,
                victim: party("victim")?,
                endpoint: system(wire.system_id)?,
                tick,
            },
            "TradeCompleted" => Self::TradeCompleted {
                proposer: party("proposer")?,
                acceptor: party("acceptor")?,
                tick,
            },
            "PlanetTerraformed" => Self::PlanetTerraformed {
                faction: party("faction")?,
                system: system(wire.system_id)?,
                tick,
            },
            "VictoryImminent" => Self::VictoryImminent {
                leader: party("leader")?,
                tick,
            },
            other => {
                return Err(D::Error::unknown_variant(other, &Self::TYPES));
            }
        })
    }
}

impl Canonical for PublicEvent {
    fn write_canonical(&self, out: &mut String) {
        let w = RecordWriter::new(out, self.event_type());
        match self {
            Self::WarDeclared {
                declarer,
                target,
                tick,
            } => w
                .field("declarer", declarer)
                .field("target", target)
                .field("tick", tick),
            Self::TreatySigned { signatories, tick }
            | Self::TreatyBroken { signatories, tick }
            | Self::AllianceFormed { signatories, tick } => {
                w.field("signatories", signatories).field("tick", tick)
            }
            Self::SystemCaptured {
                new_owner,
                system,
                tick,
            } => w
                .field("newOwner", new_owner)
                .field("system", system)
                .field("tick", tick),
            Self::BattleResolved {
                attacker,
                defender,
                system,
                tick,
            } => w
                .field("attacker", attacker)
                .field("defender", defender)
                .field("system", system)
                .field("tick", tick),
            Self::RouteEstablished {
                owner,
                endpoint,
                tick,
            } => w
                .field("owner", owner)
                .field("endpoint", endpoint)
                .field("tick", tick),
            Self::RouteRaided {
                raider,
                victim,
                tick,
            } => w
                .field("raider", raider)
                .field("victim", victim)
                .field("tick", tick),
            Self::FactionEliminated { faction, tick } => {
                w.field("faction", faction).field("tick", tick)
            }
            Self::VictoryAchieved { winner, tick } => w.field("winner", winner).field("tick", tick),
            Self::ColonyFounded {
                coloniser,
                system,
                tick,
            } => w
                .field("coloniser", coloniser)
                .field("system", system)
                .field("tick", tick),
            Self::FirstContact {
                discoverer,
                contacted,
                system,
                tick,
            } => w
                .field("discoverer", discoverer)
                .field("contacted", contacted)
                .field("system", system)
                .field("tick", tick),
            Self::TechUnlocked {
                faction,
                tech_id,
                tick,
            } => w
                .field("faction", faction)
                .field("techId", tech_id)
                .field("tick", tick),
            Self::RouteBlockaded {
                blockader,
                victim,
                endpoint,
                tick,
            } => w
                .field("blockader", blockader)
                .field("victim", victim)
                .field("endpoint", endpoint)
                .field("tick", tick),
            Self::TradeCompleted {
                proposer,
                acceptor,
                tick,
            } => w
                .field("proposer", proposer)
                .field("acceptor", acceptor)
                .field("tick", tick),
            Self::PlanetTerraformed {
                faction,
                system,
                tick,
            } => w
                .field("faction", faction)
                .field("system", system)
                .field("tick", tick),
            Self::VictoryImminent { leader, tick } => w.field("leader", leader).field("tick", tick),
        }
        .finish();
    }
}
