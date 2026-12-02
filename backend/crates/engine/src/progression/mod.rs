//! Cross-match progression: standings of a concluded match, the seat gate into
//! the large galaxy, and what a faction carries across (identity and weighted
//! reputation, never material).
//!
//! Every function here is a pure, deterministic function of its inputs.

use std::collections::BTreeMap;
use std::fmt;

use crate::compat::{is_blank, java_trim};
use crate::config::BalanceProfile;
use crate::resolve::scoring;
use crate::state::{Faction, FactionId, GameState, GameStatus, ResourceBundle};

/// A progression rule violation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProgressionError {
    /// An argument is malformed (blank name, placement out of range, match not
    /// concluded, faction absent, ...).
    #[error("{0}")]
    InvalidArgument(String),
    /// The faction's standing does not admit it to the destination galaxy.
    #[error(
        "carryOver: faction {0} is not admitted to the destination galaxy (insufficient standing)"
    )]
    NotAdmitted(FactionId),
}

/// The galaxy tier a balance profile describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GalaxySizeClass {
    /// The open-entry small galaxy.
    Small,
    /// The persistent large galaxy; entry is gated on a small-galaxy standing.
    Large,
}

impl GalaxySizeClass {
    /// Lenient parse of the profile's `progression.sizeClass`: `LARGE` (any
    /// case, surrounding whitespace ignored) is [`Large`](Self::Large);
    /// everything else, including blank, is [`Small`](Self::Small).
    #[must_use]
    pub fn from_config(raw: &str) -> Self {
        if is_blank(raw) {
            return Self::Small;
        }
        if java_trim(raw).to_uppercase() == "LARGE" {
            Self::Large
        } else {
            Self::Small
        }
    }

    /// The tier's stable name (`SMALL` / `LARGE`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Small => "SMALL",
            Self::Large => "LARGE",
        }
    }
}

impl fmt::Display for GalaxySizeClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A faction's final standing in one concluded match (or, via
/// [`crate::season::to_standing_record`], in a season leaderboard).
#[derive(Debug, Clone, PartialEq)]
pub struct StandingRecord {
    /// The faction.
    pub faction: FactionId,
    /// Its display name (non-blank).
    pub display_name: String,
    /// The tier of the galaxy the standing was earned in.
    pub size_class: GalaxySizeClass,
    /// Final composite score.
    pub score: f64,
    /// Final reputation.
    pub reputation: f64,
    /// 1-based placement (`1` = winner).
    pub placement: i32,
    /// Number of ranked factions (`>= placement`).
    pub match_size: i32,
}

impl StandingRecord {
    /// Builds a standing, checking its invariants.
    ///
    /// # Errors
    /// [`ProgressionError::InvalidArgument`] if the name is blank, the placement
    /// or match size is below 1, or the placement exceeds the match size.
    pub fn new(
        faction: FactionId,
        display_name: impl Into<String>,
        size_class: GalaxySizeClass,
        score: f64,
        reputation: f64,
        placement: i32,
        match_size: i32,
    ) -> Result<Self, ProgressionError> {
        let display_name = display_name.into();
        if is_blank(&display_name) {
            return Err(invalid("StandingRecord.displayName must be non-blank"));
        }
        if placement < 1 {
            return Err(invalid("StandingRecord.placement must be >= 1"));
        }
        if match_size < 1 {
            return Err(invalid("StandingRecord.matchSize must be >= 1"));
        }
        if placement > match_size {
            return Err(invalid(format!(
                "StandingRecord.placement ({placement}) cannot exceed matchSize ({match_size})"
            )));
        }
        Ok(Self {
            faction,
            display_name,
            size_class,
            score,
            reputation,
            placement,
            match_size,
        })
    }

    /// Whether this standing is a win (placement 1).
    #[must_use]
    pub const fn won(&self) -> bool {
        self.placement == 1
    }
}

/// What crosses the boundary between two galaxies: who the faction is and the
/// (already weighted) reputation it arrives with. Nothing material.
#[derive(Debug, Clone, PartialEq)]
pub struct CarriedIdentity {
    /// The faction.
    pub faction: FactionId,
    /// Its display name (non-blank).
    pub display_name: String,
    /// Reputation it starts the destination match with.
    pub carried_reputation: f64,
}

impl CarriedIdentity {
    /// Builds a carried identity.
    ///
    /// # Errors
    /// [`ProgressionError::InvalidArgument`] if the name is blank.
    pub fn new(
        faction: FactionId,
        display_name: impl Into<String>,
        carried_reputation: f64,
    ) -> Result<Self, ProgressionError> {
        let display_name = display_name.into();
        if is_blank(&display_name) {
            return Err(invalid("CarriedIdentity.displayName must be non-blank"));
        }
        Ok(Self {
            faction,
            display_name,
            carried_reputation,
        })
    }
}

fn invalid(message: impl Into<String>) -> ProgressionError {
    ProgressionError::InvalidArgument(message.into())
}

/// The tier of the galaxy `profile` describes.
#[must_use]
pub fn size_class_of(profile: &BalanceProfile) -> GalaxySizeClass {
    GalaxySizeClass::from_config(&profile.progression.size_class)
}

/// The final standing of `faction` in a concluded match.
///
/// # Errors
/// [`ProgressionError::InvalidArgument`] if the match is not concluded or the
/// faction is not part of it.
pub fn standing_of(
    state: &GameState,
    faction: &FactionId,
    profile: &BalanceProfile,
) -> Result<StandingRecord, ProgressionError> {
    require_concluded(state)?;
    let Some(f) = state.factions.get(faction) else {
        return Err(invalid(format!(
            "standingOf: faction {faction} absent from match"
        )));
    };
    let ranking = scoring::rank(state, profile);
    let Some(index) = ranking.iter().position(|fs| fs.faction == *faction) else {
        return Err(invalid(format!("faction {faction} not present in ranking")));
    };
    StandingRecord::new(
        f.id.clone(),
        f.name.clone(),
        size_class_of(profile),
        ranking[index].score,
        f.reputation,
        count(index + 1),
        count(ranking.len()),
    )
}

/// Every faction's final standing in a concluded match, best first.
///
/// # Errors
/// [`ProgressionError::InvalidArgument`] if the match is not concluded.
pub fn standings(
    state: &GameState,
    profile: &BalanceProfile,
) -> Result<Vec<StandingRecord>, ProgressionError> {
    require_concluded(state)?;
    let ranking = scoring::rank(state, profile);
    let tier = size_class_of(profile);
    let match_size = count(ranking.len());
    let mut out = Vec::with_capacity(ranking.len());
    for (i, fs) in ranking.iter().enumerate() {
        let Some(f) = state.factions.get(&fs.faction) else {
            continue;
        };
        out.push(StandingRecord::new(
            f.id.clone(),
            f.name.clone(),
            tier,
            fs.score,
            f.reputation,
            count(i + 1),
            match_size,
        )?);
    }
    Ok(out)
}

/// Whether a small-galaxy standing earns a seat under the destination's rules:
/// a win when wins grant seats, otherwise reaching the score threshold.
/// A standing earned outside the small galaxy never does.
#[must_use]
pub fn earns_seat(standing: &StandingRecord, destination: &BalanceProfile) -> bool {
    if standing.size_class != GalaxySizeClass::Small {
        return false;
    }
    let cfg = &destination.progression;
    if cfg.win_grants_seat && standing.won() {
        return true;
    }
    standing.score >= cfg.seat_threshold_score
}

/// Whether `standing` admits its faction to the destination galaxy. Anything
/// but the large galaxy is open entry.
#[must_use]
pub fn admits(standing: &StandingRecord, destination: &BalanceProfile) -> bool {
    if size_class_of(destination) != GalaxySizeClass::Large {
        return true;
    }
    earns_seat(standing, destination)
}

/// The identity a standing carries into `destination`: the faction, its name
/// and its reputation scaled by the destination's carry weight.
///
/// # Errors
/// Never in practice (a valid standing has a non-blank name).
pub fn carry(
    standing: &StandingRecord,
    destination: &BalanceProfile,
) -> Result<CarriedIdentity, ProgressionError> {
    let weight = destination.progression.reputation_carry_weight;
    CarriedIdentity::new(
        standing.faction.clone(),
        standing.display_name.clone(),
        standing.reputation * weight,
    )
}

/// A fresh faction for the destination galaxy: the carried identity plus the
/// destination's starter stockpile, and no technology.
#[must_use]
pub fn seed_faction(identity: &CarriedIdentity, destination: &BalanceProfile) -> Faction {
    let cfg = &destination.progression.starter_stockpile;
    let starter = ResourceBundle::new(cfg.energy, cfg.minerals, cfg.food, cfg.tech, cfg.influence);
    Faction::new(
        identity.faction.clone(),
        identity.display_name.clone(),
        identity.carried_reputation,
        starter,
        BTreeMap::new(),
    )
}

/// Carries `faction` from a concluded source match into the destination galaxy.
///
/// # Errors
/// [`ProgressionError::InvalidArgument`] if the source match is not concluded
/// or does not contain the faction; [`ProgressionError::NotAdmitted`] if its
/// standing does not admit it.
pub fn carry_over(
    source: &GameState,
    faction: &FactionId,
    source_profile: &BalanceProfile,
    destination: &BalanceProfile,
) -> Result<Faction, ProgressionError> {
    let standing = standing_of(source, faction, source_profile)?;
    if !admits(&standing, destination) {
        return Err(ProgressionError::NotAdmitted(faction.clone()));
    }
    Ok(seed_faction(&carry(&standing, destination)?, destination))
}

fn require_concluded(state: &GameState) -> Result<(), ProgressionError> {
    if state.status != GameStatus::Concluded {
        return Err(invalid(format!(
            "progression: standing can only be derived from a CONCLUDED match, was {}",
            state.status
        )));
    }
    Ok(())
}

/// A collection size as the engine's 32-bit count.
fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}
