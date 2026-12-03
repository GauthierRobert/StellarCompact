//! Match bootstrap: the opening state and static scene of a match.
//!
//! The construction itself is pure and lives in [`stellar_orchestrator::bootstrap`], so the
//! balance simulation plays on exactly the maps the server creates. This module re-exports
//! it; the server adds nothing to the layout.

pub use stellar_orchestrator::bootstrap::*;
