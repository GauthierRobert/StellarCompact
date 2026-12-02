//! Season standings: aggregating the standings of several concluded matches
//! into one leaderboard, and gating large-galaxy seats on it.
//!
//! Every function here is a pure, deterministic function of its inputs.

use std::collections::BTreeMap;

use crate::compat::is_blank;
use crate::config::BalanceProfile;
use crate::progression::{self, GalaxySizeClass, ProgressionError, StandingRecord};
use crate::resolve::jmath;
use crate::state::FactionId;

/// A season rule violation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SeasonError {
    /// An argument is malformed (blank id, counts out of range, mixed tiers, ...).
    #[error("{0}")]
    InvalidArgument(String),
}

impl From<ProgressionError> for SeasonError {
    fn from(e: ProgressionError) -> Self {
        Self::InvalidArgument(e.to_string())
    }
}

fn invalid(message: impl Into<String>) -> SeasonError {
    SeasonError::InvalidArgument(message.into())
}

/// A season: an id and the standings of every match concluded in it so far,
/// in the order the matches were recorded.
#[derive(Debug, Clone, PartialEq)]
pub struct Season {
    /// The season id (non-blank).
    pub season_id: String,
    /// All recorded match standings, match after match.
    pub match_standings: Vec<StandingRecord>,
}

impl Season {
    /// Builds a season from already-recorded standings.
    ///
    /// # Errors
    /// [`SeasonError::InvalidArgument`] if the id is blank.
    pub fn new(
        season_id: impl Into<String>,
        match_standings: Vec<StandingRecord>,
    ) -> Result<Self, SeasonError> {
        let season_id = season_id.into();
        if is_blank(&season_id) {
            return Err(invalid("Season.seasonId must be non-blank"));
        }
        Ok(Self {
            season_id,
            match_standings,
        })
    }

    /// Opens an empty season.
    ///
    /// # Errors
    /// [`SeasonError::InvalidArgument`] if the id is blank.
    pub fn open(season_id: impl Into<String>) -> Result<Self, SeasonError> {
        Self::new(season_id, Vec::new())
    }

    /// Records one concluded match's standings.
    #[must_use]
    pub fn with_match(mut self, standings: impl IntoIterator<Item = StandingRecord>) -> Self {
        self.match_standings.extend(standings);
        self
    }

    /// The season leaderboard under `profile` (see [`aggregate`]).
    ///
    /// # Errors
    /// As [`aggregate`].
    pub fn leaderboard(
        &self,
        profile: &BalanceProfile,
    ) -> Result<Vec<SeasonStanding>, SeasonError> {
        aggregate(&self.match_standings, profile)
    }
}

/// One faction's line of a season leaderboard.
#[derive(Debug, Clone, PartialEq)]
pub struct SeasonStanding {
    /// The faction.
    pub faction: FactionId,
    /// Its display name (non-blank; taken from its first recorded match).
    pub display_name: String,
    /// The tier all of its matches were played in.
    pub size_class: GalaxySizeClass,
    /// The season score.
    pub aggregate_score: f64,
    /// Matches played (`>= 1`).
    pub matches_played: i32,
    /// Matches won (in `[0, matches_played]`).
    pub wins: i32,
    /// Best (lowest) placement over the season (`>= 1`).
    pub best_placement: i32,
    /// Highest final reputation over the season.
    pub best_reputation: f64,
    /// 1-based leaderboard rank.
    pub season_rank: i32,
}

impl SeasonStanding {
    /// Builds a leaderboard line, checking its invariants.
    ///
    /// # Errors
    /// [`SeasonError::InvalidArgument`] if the name is blank or a count is out
    /// of range.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        faction: FactionId,
        display_name: impl Into<String>,
        size_class: GalaxySizeClass,
        aggregate_score: f64,
        matches_played: i32,
        wins: i32,
        best_placement: i32,
        best_reputation: f64,
        season_rank: i32,
    ) -> Result<Self, SeasonError> {
        let display_name = display_name.into();
        if is_blank(&display_name) {
            return Err(invalid("SeasonStanding.displayName must be non-blank"));
        }
        if matches_played < 1 {
            return Err(invalid("SeasonStanding.matchesPlayed must be >= 1"));
        }
        if wins < 0 || wins > matches_played {
            return Err(invalid(format!(
                "SeasonStanding.wins ({wins}) must be in [0, matchesPlayed]"
            )));
        }
        if best_placement < 1 {
            return Err(invalid("SeasonStanding.bestPlacement must be >= 1"));
        }
        if season_rank < 1 {
            return Err(invalid("SeasonStanding.seasonRank must be >= 1"));
        }
        Ok(Self {
            faction,
            display_name,
            size_class,
            aggregate_score,
            matches_played,
            wins,
            best_placement,
            best_reputation,
            season_rank,
        })
    }

    /// Whether the faction won at least one match this season.
    #[must_use]
    pub const fn won_any(&self) -> bool {
        self.best_placement == 1
    }
}

struct Accumulator {
    display_name: String,
    size_class: GalaxySizeClass,
    score_sum: f64,
    matches_played: i32,
    wins: i32,
    best_placement: i32,
    best_reputation: f64,
}

/// Aggregates match standings into the season leaderboard.
///
/// Per faction: `matchScoreWeight * sum(score) + winBonus * wins +
/// participationBonus * matchesPlayed`. Scores are summed in the order the
/// records are given. The board is ordered by aggregate score descending, ties
/// by faction id ascending; `season_rank` is the 1-based position.
///
/// # Errors
/// [`SeasonError::InvalidArgument`] if one faction's records mix galaxy tiers.
pub fn aggregate(
    match_standings: &[StandingRecord],
    profile: &BalanceProfile,
) -> Result<Vec<SeasonStanding>, SeasonError> {
    let cfg = &profile.season;
    let mut by_faction: BTreeMap<&FactionId, Accumulator> = BTreeMap::new();
    for record in match_standings {
        let acc = by_faction
            .entry(&record.faction)
            .or_insert_with(|| Accumulator {
                display_name: record.display_name.clone(),
                size_class: record.size_class,
                score_sum: 0.0,
                matches_played: 0,
                wins: 0,
                best_placement: i32::MAX,
                best_reputation: f64::NEG_INFINITY,
            });
        if acc.size_class != record.size_class {
            return Err(invalid(format!(
                "aggregate: season mixes tiers for faction {} ({} vs {})",
                record.faction, acc.size_class, record.size_class
            )));
        }
        acc.score_sum += record.score;
        acc.matches_played += 1;
        if record.won() {
            acc.wins += 1;
        }
        if record.placement < acc.best_placement {
            acc.best_placement = record.placement;
        }
        if record.reputation > acc.best_reputation {
            acc.best_reputation = record.reputation;
        }
    }

    let mut scored: Vec<(&FactionId, f64, Accumulator)> = by_faction
        .into_iter()
        .map(|(faction, acc)| {
            let aggregate_score = cfg.match_score_weight * acc.score_sum
                + cfg.win_bonus * f64::from(acc.wins)
                + cfg.participation_bonus * f64::from(acc.matches_played);
            (faction, aggregate_score, acc)
        })
        .collect();
    // Faction-id order from the map; the stable sort keeps it for equal scores.
    scored.sort_by(|a, b| jmath::double_cmp(b.1, a.1).then_with(|| a.0.cmp(b.0)));

    let mut out = Vec::with_capacity(scored.len());
    for (i, (faction, aggregate_score, acc)) in scored.into_iter().enumerate() {
        out.push(SeasonStanding::new(
            faction.clone(),
            acc.display_name,
            acc.size_class,
            aggregate_score,
            acc.matches_played,
            acc.wins,
            acc.best_placement,
            acc.best_reputation,
            i32::try_from(i + 1).unwrap_or(i32::MAX),
        )?);
    }
    Ok(out)
}

/// A season line as a [`StandingRecord`], so the progression seat gate can
/// judge it: score = aggregate score, reputation = best reputation, placement
/// = season rank, match size = leaderboard size.
///
/// # Errors
/// [`SeasonError::InvalidArgument`] if `leaderboard_size` is below the rank.
pub fn to_standing_record(
    standing: &SeasonStanding,
    leaderboard_size: i32,
) -> Result<StandingRecord, SeasonError> {
    if leaderboard_size < standing.season_rank {
        return Err(invalid(format!(
            "toStandingRecord: leaderboardSize ({leaderboard_size}) < seasonRank ({})",
            standing.season_rank
        )));
    }
    Ok(StandingRecord::new(
        standing.faction.clone(),
        standing.display_name.clone(),
        standing.size_class,
        standing.aggregate_score,
        standing.best_reputation,
        standing.season_rank,
        leaderboard_size,
    )?)
}

/// Whether a season standing admits its faction to the destination galaxy: it
/// must have played the destination's minimum number of matches, then pass the
/// progression gate ([`progression::admits`]) on its season record.
///
/// # Errors
/// As [`to_standing_record`].
pub fn admits(
    standing: &SeasonStanding,
    leaderboard_size: i32,
    destination: &BalanceProfile,
) -> Result<bool, SeasonError> {
    if standing.matches_played < destination.season.min_matches_for_seat {
        return Ok(false);
    }
    let record = to_standing_record(standing, leaderboard_size)?;
    Ok(progression::admits(&record, destination))
}
