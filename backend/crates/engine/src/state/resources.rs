//! The five-resource stockpile bundle.

use serde::{Deserialize, Serialize};

use crate::canonical_record;

/// A stockpile (or cost, or yield) of the five resources: the four physical
/// goods Energy/Minerals/Food/Tech plus the political capital Influence.
///
/// Arithmetic is component-wise and returns a new bundle; nothing rounds here —
/// rounding policy belongs to the resolver. On the wire an omitted component is
/// zero.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceBundle {
    /// Energy.
    #[serde(default)]
    pub energy: f64,
    /// Minerals.
    #[serde(default)]
    pub minerals: f64,
    /// Food.
    #[serde(default)]
    pub food: f64,
    /// Tech.
    #[serde(default)]
    pub tech: f64,
    /// Influence (never market-traded).
    #[serde(default)]
    pub influence: f64,
}

canonical_record!(ResourceBundle as "ResourceBundle" {
    energy => "energy",
    minerals => "minerals",
    food => "food",
    tech => "tech",
    influence => "influence",
});

impl ResourceBundle {
    /// The all-zero bundle — the additive identity.
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0, 0.0, 0.0);

    /// Builds a bundle from its five components.
    #[must_use]
    pub const fn new(energy: f64, minerals: f64, food: f64, tech: f64, influence: f64) -> Self {
        Self {
            energy,
            minerals,
            food,
            tech,
            influence,
        }
    }

    /// Component-wise sum.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        Self::new(
            self.energy + other.energy,
            self.minerals + other.minerals,
            self.food + other.food,
            self.tech + other.tech,
            self.influence + other.influence,
        )
    }

    /// Component-wise difference `self - other`. May go negative: callers that
    /// must not overspend gate on [`Self::can_afford`] first.
    #[must_use]
    pub fn minus(self, other: Self) -> Self {
        Self::new(
            self.energy - other.energy,
            self.minerals - other.minerals,
            self.food - other.food,
            self.tech - other.tech,
            self.influence - other.influence,
        )
    }

    /// Every component multiplied by `factor`.
    #[must_use]
    pub fn scale(self, factor: f64) -> Self {
        Self::new(
            self.energy * factor,
            self.minerals * factor,
            self.food * factor,
            self.tech * factor,
            self.influence * factor,
        )
    }

    /// True iff this bundle covers `cost` in every component.
    #[must_use]
    pub fn can_afford(self, cost: Self) -> bool {
        self.energy >= cost.energy
            && self.minerals >= cost.minerals
            && self.food >= cost.food
            && self.tech >= cost.tech
            && self.influence >= cost.influence
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_is_component_wise_and_copy_on_write() {
        let a = ResourceBundle::new(10.0, 10.0, 10.0, 10.0, 10.0);
        let cost = ResourceBundle::new(3.0, 0.0, 12.0, 0.0, 0.0);
        assert!(!a.can_afford(cost), "cannot afford 12 food from 10");
        let scaled = a.scale(2.0);
        assert_eq!(scaled.energy, 20.0);
        assert_eq!(a.energy, 10.0, "scale must not mutate the source bundle");
        assert_eq!(
            a.plus(cost),
            ResourceBundle::new(13.0, 10.0, 22.0, 10.0, 10.0)
        );
        assert_eq!(
            a.minus(cost),
            ResourceBundle::new(7.0, 10.0, -2.0, 10.0, 10.0)
        );
        assert!(a.can_afford(ResourceBundle::ZERO));
    }

    #[test]
    fn omitted_components_default_to_zero_and_unknown_keys_fail() {
        let b: ResourceBundle = serde_json::from_str(r#"{"energy":1}"#).unwrap();
        assert_eq!(b, ResourceBundle::new(1.0, 0.0, 0.0, 0.0, 0.0));
        assert!(serde_json::from_str::<ResourceBundle>(r#"{"gold":1}"#).is_err());
    }
}
