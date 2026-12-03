//! The closed enumerations of the game state.
//!
//! Each constant keeps its original `SCREAMING_SNAKE` wire name; gameplay numbers
//! attached to a constant live in the balance profile under its `config_key()`.

use crate::macros::java_enum;

java_enum! {
    /// Match lifecycle: `CREATED -> LOBBY -> RUNNING -> (PAUSED <-> RUNNING) ->
    /// CONCLUDED -> ARCHIVED`. The resolver only ever advances a `RUNNING` match;
    /// legal moves are guarded by [`super::lifecycle`].
    pub enum GameStatus as "GameStatus" {
        /// A galaxy is seeded with parameters but not yet open to factions.
        Created => "CREATED",
        /// Open for factions to join before the first tick.
        Lobby => "LOBBY",
        /// The tick loop is advancing; resolution happens here.
        Running => "RUNNING",
        /// Loop halted, state frozen, resumable.
        Paused => "PAUSED",
        /// A victory condition fired; no further ticks.
        Concluded => "CONCLUDED",
        /// State and full event log retained for replay/analysis.
        Archived => "ARCHIVED",
    }
}

java_enum! {
    /// Planet biome: fixes base yields and colonisation difficulty (both config).
    pub enum Biome as "Biome" {
        /// Comfortable cradle world; favours Food.
        Oceanic => "OCEANIC",
        /// Generalist, balanced yields.
        Terran => "TERRAN",
        /// Favours Minerals.
        Arid => "ARID",
        /// Favours Energy (solar).
        Desert => "DESERT",
        /// Hostile, high reward; favours Minerals and Energy.
        Volcanic => "VOLCANIC",
        /// Sparse but valuable; favours Tech.
        Frozen => "FROZEN",
        /// Yields nothing until terraformed.
        Toxic => "TOXIC",
        /// No ground slots, orbital only.
        GasGiant => "GAS_GIANT",
    }
}

impl Biome {
    /// Key under which this biome's tunables appear in a balance profile
    /// (e.g. `resources.biomeYields`).
    #[must_use]
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Oceanic => "oceanic",
            Self::Terran => "terran",
            Self::Arid => "arid",
            Self::Desert => "desert",
            Self::Volcanic => "volcanic",
            Self::Frozen => "frozen",
            Self::Toxic => "toxic",
            Self::GasGiant => "gasGiant",
        }
    }
}

java_enum! {
    /// State of a building in a planet slot.
    pub enum BuildingStatus as "BuildingStatus" {
        /// Queued/under construction; `progress` advances toward the build time.
        UnderConstruction => "UNDER_CONSTRUCTION",
        /// Built and providing its effect.
        Active => "ACTIVE",
        /// Built but disabled (e.g. unpaid upkeep); produces nothing.
        Idle => "IDLE",
    }
}

java_enum! {
    /// The closed set of buildings that occupy planet slots. Costs, build times
    /// and effects are config, keyed by [`BuildingType::config_key`].
    pub enum BuildingType as "BuildingType" {
        /// +Minerals.
        Mine => "MINE",
        /// +Energy.
        SolarArray => "SOLAR_ARRAY",
        /// +Food.
        Farm => "FARM",
        /// +Tech.
        ResearchLab => "RESEARCH_LAB",
        /// Enables an order book at this system.
        MarketHub => "MARKET_HUB",
        /// Enables fleet construction here.
        Shipyard => "SHIPYARD",
        /// System defensive bonus in combat.
        DefensePlatform => "DEFENSE_PLATFORM",
        /// One-time and ongoing Influence.
        Monument => "MONUMENT",
        /// Slowly upgrades a hostile biome toward habitable.
        Terraformer => "TERRAFORMER",
        /// Megastructure (Type-I assist): orbital solar power lattice.
        OrbitalLattice => "ORBITAL_LATTICE",
        /// Megastructure (Type-II): collectors shrouding the star.
        DysonSwarm => "DYSON_SWARM",
        /// Megastructure (Type-II): star-lifting stellar engine.
        StellarEngine => "STELLAR_ENGINE",
        /// Megastructure (Type-II): nested Dyson computer.
        MatrioshkaBrain => "MATRIOSHKA_BRAIN",
        /// Megastructure (Type-III): black-hole power tap.
        BlackHoleTap => "BLACK_HOLE_TAP",
    }
}

impl BuildingType {
    /// Key under which this building's tunables appear in the balance profile.
    #[must_use]
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Mine => "mine",
            Self::SolarArray => "solarArray",
            Self::Farm => "farm",
            Self::ResearchLab => "researchLab",
            Self::MarketHub => "marketHub",
            Self::Shipyard => "shipyard",
            Self::DefensePlatform => "defensePlatform",
            Self::Monument => "monument",
            Self::Terraformer => "terraformer",
            Self::OrbitalLattice => "orbitalLattice",
            Self::DysonSwarm => "dysonSwarm",
            Self::StellarEngine => "stellarEngine",
            Self::MatrioshkaBrain => "matrioshkaBrain",
            Self::BlackHoleTap => "blackHoleTap",
        }
    }

    /// True for the Kardashev megastructures: built through the ordinary Build
    /// pipeline, but they contribute captured watts instead of an economy resource.
    #[must_use]
    pub const fn is_megastructure(self) -> bool {
        match self {
            Self::OrbitalLattice
            | Self::DysonSwarm
            | Self::StellarEngine
            | Self::MatrioshkaBrain
            | Self::BlackHoleTap => true,
            Self::Mine
            | Self::SolarArray
            | Self::Farm
            | Self::ResearchLab
            | Self::MarketHub
            | Self::Shipyard
            | Self::DefensePlatform
            | Self::Monument
            | Self::Terraformer => false,
        }
    }
}

java_enum! {
    /// Posture of a fleet, feeding the stance modifier of the combat model.
    pub enum FleetStance as "FleetStance" {
        /// Maximises attack contribution; weaker on defence.
        Aggressive => "AGGRESSIVE",
        /// Balanced posture.
        Balanced => "BALANCED",
        /// Favours defence/holding; weaker on attack.
        Defensive => "DEFENSIVE",
        /// Avoids combat where possible.
        Evasive => "EVASIVE",
    }
}

java_enum! {
    /// Side of a market order.
    pub enum MarketSide as "MarketSide" {
        /// A limit buy: buy at price <= p.
        Buy => "BUY",
        /// A limit sell: sell at price >= p.
        Sell => "SELL",
    }
}

java_enum! {
    /// Lifecycle of a market order.
    pub enum OrderStatus as "OrderStatus" {
        /// Resting in the book, unmatched.
        Open => "OPEN",
        /// Partially matched; the remaining quantity still rests.
        PartiallyFilled => "PARTIALLY_FILLED",
        /// Fully matched and settled.
        Filled => "FILLED",
        /// Withdrawn before being fully filled.
        Cancelled => "CANCELLED",
    }
}

java_enum! {
    /// The four physical, tradeable resources. Influence is deliberately
    /// excluded: it accrues and is granted by treaty, never market-traded.
    pub enum PhysicalResource as "PhysicalResource" {
        /// Energy.
        Energy => "ENERGY",
        /// Minerals.
        Minerals => "MINERALS",
        /// Food.
        Food => "FOOD",
        /// Tech.
        Tech => "TECH",
    }
}

java_enum! {
    /// Kind of an established route.
    pub enum RouteKind as "RouteKind" {
        /// Intra-alliance, protected.
        Allied => "ALLIED",
        /// Cross-faction trade pact.
        Commercial => "COMMERCIAL",
        /// Runs through disputed space; vulnerable.
        Contested => "CONTESTED",
    }
}

java_enum! {
    /// Operational status of a route.
    pub enum RouteStatus as "RouteStatus" {
        /// Carrying its configured throughput.
        Active => "ACTIVE",
        /// Throughput choked by a hostile blockade.
        Blockaded => "BLOCKADED",
        /// Suspended (endpoint lost, treaty lapsed) but not deleted.
        Suspended => "SUSPENDED",
    }
}

java_enum! {
    /// Per-faction status of a tech node.
    pub enum TechStatus as "TechStatus" {
        /// Not yet started.
        Locked => "LOCKED",
        /// Being researched; `progress` advances toward the research time.
        Researching => "RESEARCHING",
        /// Unlocked; its multipliers/unlocks apply.
        Unlocked => "UNLOCKED",
    }
}

java_enum! {
    /// Lifecycle of a treaty. An ended treaty stays in state so the public
    /// event/reputation history can reference it.
    pub enum TreatyStatus as "TreatyStatus" {
        /// Offered, awaiting accept/decline.
        Proposed => "PROPOSED",
        /// Accepted and engine-enforced.
        Active => "ACTIVE",
        /// Ran to its expiry tick, or was declined.
        Expired => "EXPIRED",
        /// Terminated early by `BreakTreaty` (public, reputation-penalised).
        Broken => "BROKEN",
    }
}

java_enum! {
    /// The closed set of treaty types the engine enforces.
    pub enum TreatyType as "TreatyType" {
        /// Suspends war for a duration; attacks between parties are illegal.
        Ceasefire => "CEASEFIRE",
        /// Attack/DeclareWar between parties illegal until broken.
        NonAggression => "NON_AGGRESSION",
        /// Enables preferential routes and pricing between parties.
        TradePact => "TRADE_PACT",
        /// Signatories may join an attacked partner's defence.
        DefensivePact => "DEFENSIVE_PACT",
        /// Non-aggression, shared vision, allied routes and pooled votes.
        Alliance => "ALLIANCE",
        /// Vassal pays tribute and cannot declare war independently.
        Vassalage => "VASSALAGE",
    }
}

impl TreatyType {
    /// Key into the balance profile's `diplomacy.treatyEnforcement` weights.
    #[must_use]
    pub const fn config_key(self) -> &'static str {
        match self {
            Self::Ceasefire => "ceasefire",
            Self::NonAggression => "nonAggression",
            Self::TradePact => "tradePact",
            Self::DefensivePact => "defensivePact",
            Self::Alliance => "alliance",
            Self::Vassalage => "vassalage",
        }
    }

    /// True for the treaties that forbid hostility between their parties
    /// while active: Ceasefire, Non-Aggression and Alliance. Signing one ends
    /// a war between its parties; `DeclareWar` and every kinetic action
    /// against the other party are rejected until it is broken or lapses.
    #[must_use]
    pub const fn forbids_hostility(self) -> bool {
        matches!(self, Self::Ceasefire | Self::NonAggression | Self::Alliance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::canonical;

    #[test]
    fn enums_use_their_wire_names_everywhere() {
        assert_eq!(
            serde_json::to_string(&BuildingStatus::UnderConstruction).unwrap(),
            "\"UNDER_CONSTRUCTION\""
        );
        assert_eq!(
            serde_json::from_str::<Biome>("\"GAS_GIANT\"").unwrap(),
            Biome::GasGiant
        );
        assert!(serde_json::from_str::<Biome>("\"gas_giant\"").is_err());
        assert_eq!(
            canonical(&TreatyType::NonAggression),
            "TreatyType.NON_AGGRESSION"
        );
        assert_eq!(GameStatus::from_name("PAUSED"), Some(GameStatus::Paused));
        assert_eq!(GameStatus::ALL.len(), 6);
        assert_eq!(BuildingType::ALL.len(), 14);
    }

    #[test]
    fn megastructures_are_exactly_the_five_kardashev_buildings() {
        let megas: Vec<_> = BuildingType::ALL
            .iter()
            .filter(|b| b.is_megastructure())
            .map(|b| b.config_key())
            .collect();
        assert_eq!(
            megas,
            [
                "orbitalLattice",
                "dysonSwarm",
                "stellarEngine",
                "matrioshkaBrain",
                "blackHoleTap"
            ]
        );
    }
}
