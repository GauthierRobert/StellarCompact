//! Local-salt domains: what keeps two rolls in the same tick independent.

use super::seed::mix_bits;

/// The closed set of local-salt domains.
///
/// Every seeded roll first picks a domain (the *kind* of roll) and then mixes in
/// a per-instance key, so combat for battle 7 and an espionage roll for
/// operation 7 draw well-separated streams. Each tag is a fixed odd 64-bit
/// constant, so switching domain avalanches about half the seed bits.
///
/// **The tags are part of the replay contract: never reorder or renumber them.**
/// A new domain appends a new constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SaltDomain {
    /// Combat variance roll, keyed by battle id.
    Combat,
    /// Mid-transit interception checks, keyed by fleet/lane id.
    Interception,
    /// Espionage / sabotage success rolls, keyed by operation id.
    Espionage,
    /// Route-raid shipment-steal rolls, keyed by route id.
    Raid,
    /// Market price/time tie-break ordering, keyed by hub/order id.
    MarketTiebreak,
    /// Tick-level public-event selection, keyed by an event group id.
    Event,
    /// Deficit-attrition rounding rolls, keyed by fleet and ship spec.
    Attrition,
}

impl SaltDomain {
    /// Every domain, in declaration order.
    pub const ALL: [Self; 7] = [
        Self::Combat,
        Self::Interception,
        Self::Espionage,
        Self::Raid,
        Self::MarketTiebreak,
        Self::Event,
        Self::Attrition,
    ];

    const fn tag_bits(self) -> u64 {
        match self {
            Self::Combat => 0x51F3_C9A7_E2B1_4D6B,
            Self::Interception => 0x9A6B_4F18_D3E7_205F,
            Self::Espionage => 0xC4D9_A03B_5E81_762D,
            Self::Raid => 0x2E71_58BC_9F4A_06D3,
            Self::MarketTiebreak => 0x7B3E_1C5A_9D02_486F,
            Self::Event => 0xF1A4_D78E_36C9_520B,
            Self::Attrition => 0x3D85_B2E6_7A1F_C049,
        }
    }

    /// The fixed 64-bit avalanche tag of this domain.
    #[must_use]
    pub const fn domain_tag(self) -> i64 {
        self.tag_bits().cast_signed()
    }

    /// Builds a `localSalt` from a numeric call-site key. Both key and tag pass
    /// through the finaliser so neither survives as a low-entropy region.
    #[must_use]
    pub const fn salt(self, key: i64) -> i64 {
        mix_bits(self.tag_bits() ^ mix_bits(key.cast_unsigned())).cast_signed()
    }

    /// Builds a `localSalt` from a textual call-site key (a string id): the text
    /// is folded with [`Self::hash_string`], then treated like a numeric key.
    #[must_use]
    pub fn salt_str(self, key: &str) -> i64 {
        self.salt(Self::hash_string(key))
    }

    /// Stable 64-bit hash of a string: an FNV-1a fold over its UTF-8 bytes
    /// finished with the SplitMix64 avalanche.
    #[must_use]
    pub fn hash_string(key: &str) -> i64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325; // 64-bit FNV offset basis
        for &byte in key.as_bytes() {
            h ^= u64::from(byte);
            h = h.wrapping_mul(0x0000_0100_0000_01B3); // 64-bit FNV prime
        }
        mix_bits(h).cast_signed()
    }
}
