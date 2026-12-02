//! Crate-internal macros shared by the domain modules.

/// Declares a closed enum whose wire spelling, canonical-hash spelling and
/// `name()` are the original `SCREAMING_SNAKE` constants.
///
/// Generates: the enum (declaration order is its `Ord`, as in the Java original),
/// serde impls pinned to the wire names, `ALL`, `name()`, `from_name()`,
/// `Display` and [`Canonical`](crate::hash::Canonical) (`Type.NAME`).
macro_rules! java_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident as $java:literal {
            $( $(#[$vmeta:meta])* $variant:ident => $wire:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash,
            serde::Serialize, serde::Deserialize,
        )]
        $vis enum $name {
            $( $(#[$vmeta])* #[serde(rename = $wire)] $variant ),+
        }

        impl $name {
            /// Every constant, in declaration order.
            pub const ALL: &'static [Self] = &[ $(Self::$variant),+ ];

            /// The stable wire / hash name of this constant.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $wire),+ }
            }

            /// Looks a constant up by its exact wire name.
            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($wire => Some(Self::$variant),)+ _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }

        impl $crate::hash::Canonical for $name {
            fn write_canonical(&self, out: &mut String) {
                out.push_str($java);
                out.push('.');
                out.push_str(self.name());
            }
        }
    };
}
pub(crate) use java_enum;

/// Wires up `Serialize`/`Deserialize` for a type that derives them with
/// `#[serde(remote = "Self")]`, running the type's `validate()` on every
/// deserialisation so untrusted or persisted JSON can never yield a value that
/// violates the type's invariants.
macro_rules! validated_serde {
    ($ty:ty) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                <$ty>::serialize(self, serializer)
            }
        }

        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = <$ty>::deserialize(deserializer)?;
                value.validate().map_err(serde::de::Error::custom)?;
                Ok(value)
            }
        }
    };
}
pub(crate) use validated_serde;

/// `deserialize_with` helper: an explicit JSON `null` (or, with
/// `#[serde(default)]`, an absent key) becomes the type's default. Mirrors the
/// additive, forward-compatible fields of the original records.
pub(crate) fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    use serde::Deserialize;
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
