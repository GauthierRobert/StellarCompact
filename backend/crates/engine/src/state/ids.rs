//! Typed identifiers.
//!
//! Each id is a thin newtype over a non-blank string so a `FactionId` can never
//! be passed where a `SystemId` is expected. On the wire an id is a bare JSON
//! string (also when used as a map key).
//!
//! Ordering is Java `String.compareTo` order (UTF-16 code units, see
//! [`crate::compat::java_str_cmp`]): every "by faction id, then submission order"
//! rule and every `BTreeMap` keyed by an id iterates exactly as the original
//! engine sorted them.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use crate::compat::{is_blank, java_str_cmp};
use crate::hash::{Canonical, RecordWriter};

use super::StateError;

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            /// Creates an id from a trusted (engine-minted or literal) value.
            ///
            /// # Panics
            /// Panics if `value` is blank. Use [`Self::try_new`] (or `parse`,
            /// `TryFrom<String>`, serde) for untrusted input.
            #[must_use]
            pub fn new(value: impl Into<String>) -> Self {
                match Self::try_new(value) {
                    Ok(id) => id,
                    Err(e) => panic!("{e}"),
                }
            }

            /// Creates an id, rejecting a blank value.
            pub fn try_new(value: impl Into<String>) -> Result<Self, StateError> {
                let value = value.into();
                if is_blank(&value) {
                    return Err(StateError::invalid(concat!(
                        stringify!($name),
                        " value must be non-blank"
                    )));
                }
                Ok(Self(value))
            }

            /// The raw id text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consumes the id, returning the raw text.
            #[must_use]
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl Ord for $name {
            fn cmp(&self, other: &Self) -> Ordering {
                java_str_cmp(&self.0, &other.0)
            }
        }

        impl PartialOrd for $name {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = StateError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::try_new(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = StateError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::try_new(value)
            }
        }

        impl From<$name> for String {
            fn from(id: $name) -> Self {
                id.0
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                Self::try_new(value).map_err(serde::de::Error::custom)
            }
        }

        impl Canonical for $name {
            fn write_canonical(&self, out: &mut String) {
                RecordWriter::new(out, stringify!($name))
                    .field("value", self.as_str())
                    .finish();
            }
        }
    };
}

id_type!(
    /// Identifies a faction (a Sovereign's seat in the match).
    FactionId
);
id_type!(
    /// Identifies an active system — the unit of ownership.
    SystemId
);
id_type!(
    /// Identifies a planet inside an active system.
    PlanetId
);
id_type!(
    /// Identifies a fleet.
    FleetId
);
id_type!(
    /// Identifies a treaty (proposed, active or ended).
    TreatyId
);
id_type!(
    /// Identifies an established route.
    RouteId
);
id_type!(
    /// Identifies a market order or a directed trade offer.
    MarketOrderId
);
id_type!(
    /// Identifies a ship under construction at a shipyard.
    ShipBuildId
);
id_type!(
    /// Identifies a tech node; the value is the node's key in the balance profile.
    TechId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_ids_are_rejected() {
        assert!(FactionId::try_new("").is_err());
        assert!(SystemId::try_new("  \t").is_err());
        assert!("ok".parse::<FleetId>().is_ok());
        assert!(serde_json::from_str::<TechId>("\" \"").is_err());
        assert!(serde_json::from_str::<TechId>("5").is_err());
    }

    #[test]
    fn ids_serialise_as_bare_strings() {
        let id = RouteId::new("route-1");
        assert_eq!(serde_json::to_string(&id).unwrap(), "\"route-1\"");
        assert_eq!(serde_json::from_str::<RouteId>("\"route-1\"").unwrap(), id);
        assert_eq!(id.to_string(), "route-1");
    }

    #[test]
    fn ordering_is_java_string_order() {
        assert!(FactionId::new("alpha") < FactionId::new("beta"));
        assert!(FactionId::new("Z") < FactionId::new("a"));
        assert!(FactionId::new("\u{1D518}") < FactionId::new("\u{FF5E}"));
    }
}
