//! Authoritative game state: typed ids, closed enums, value records and the
//! [`GameState`] snapshot.
//!
//! All types are plain owned values with public fields (`Clone`, no interior
//! mutability). Invariants the original records enforced in their constructors
//! are checked by each type's `validate()`, which runs automatically on every
//! deserialisation; code that builds values directly is trusted engine code and
//! may call `validate()` itself. See [`GameState`] for how snapshots are updated.

mod enums;
mod error;
mod faction;
mod fleet;
mod game_state;
mod ids;
pub mod lifecycle;
mod market;
mod mechanics;
mod resources;
mod route;
mod system;
mod treaty;
mod war;

pub use enums::{
    Biome, BuildingStatus, BuildingType, FleetStance, GameStatus, MarketSide, OrderStatus,
    PhysicalResource, RouteKind, RouteStatus, TechStatus, TreatyStatus, TreatyType,
};
pub use error::StateError;
pub use faction::{Faction, TechProgress};
pub use fleet::{Fleet, Ship};
pub use game_state::GameState;
pub use ids::{
    FactionId, FleetId, MarketOrderId, PlanetId, RouteId, ShipBuildId, SystemId, TechId, TreatyId,
};
pub use market::MarketOrder;
pub use mechanics::{ShipBuild, TradeOffer, VictoryHold, marks};
pub use resources::ResourceBundle;
pub use route::Route;
pub use system::{ActiveSystem, Building, Coords, Planet};
pub use treaty::Treaty;
pub use war::WarState;
