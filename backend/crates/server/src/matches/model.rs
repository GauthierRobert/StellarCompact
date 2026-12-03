//! What a match *is* outside the engine: its static metadata, the immutable read snapshot
//! REST handlers serve from, the public overlay index and the wire DTOs.
//!
//! Everything here is a strictly public projection unless it says otherwise: the
//! authoritative [`GameState`] never leaves the server, and a faction's private perception is
//! only ever produced by `WorldViewBuilder` (see `service`).

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stellar_engine::{
    config::BalanceProfile,
    resolve::{Scoring, scoring, victory},
    state::{FactionId, GameState, GameStatus, RouteStatus, SystemId},
};
use stellar_galaxy::GalaxyShape;
use stellar_orchestrator::Inbox;
use uuid::Uuid;

use super::{
    bootstrap::{GalaxySize, MatchScene, faction_ids},
    seats::SeatType,
    store::{GameSummary, StoredEvent},
};

/// Deterministic faction colours, by seat index. Presentation only — never an engine input.
const TINTS: [&str; 8] = [
    "#4F9DFF", "#FF6B5E", "#59D98E", "#FFC94D", "#B98CFF", "#3FD6D0", "#FF8FC7", "#C9D36A",
];

/// The tint of the `index`-th seat (0-based).
#[must_use]
pub fn tint_of(index: usize) -> &'static str {
    TINTS[index % TINTS.len()]
}

/// Who may take a seat of a match (fixed at creation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoinPolicy {
    /// Any authenticated principal may take a free seat.
    Open,
    /// Only the creator, or a principal presenting the match's join code.
    #[default]
    Invite,
}

impl JoinPolicy {
    /// The wire name (`open` | `invite`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Invite => "invite",
        }
    }

    /// Parses a wire name, case-insensitively.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Self::Open),
            "invite" => Some(Self::Invite),
            _ => None,
        }
    }
}

/// Creation parameters, stored verbatim in the game row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchParams {
    /// Seats in the match (already clamped).
    pub faction_count: usize,
    /// Seat types in seat order (`SCRIPTED` | `AGGRESSIVE` | `LLM`).
    pub seats: Vec<String>,
    /// `SMALL` | `MEDIUM` | `LARGE`.
    pub size: String,
    /// Galaxy shape (size class of the procedural galaxy): `small` | `medium` | `large` |
    /// `colossal`. Absent in rows written before shapes existed, which are `small`.
    #[serde(default = "default_galaxy_shape")]
    pub galaxy_shape: String,
    /// Tick cadence in milliseconds (already clamped to the configured bounds).
    pub tick_interval_ms: u64,
    /// The principal that created the match, if it was authenticated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_by: Option<String>,
    /// Whether this is the boot-time demo match.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub demo: bool,
    /// Informational only: the active victory condition lives in the balance profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victory_condition: Option<String>,
    /// Who may take a seat. Absent in rows written before join policies existed, which are
    /// `invite` (creator only: they have no code).
    #[serde(default)]
    pub join_policy: JoinPolicy,
    /// The secret an invitee presents to take a seat of an `invite` match. Server-side only:
    /// it is returned to the creator, never part of a public payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_code: Option<String>,
}

fn default_galaxy_shape() -> String {
    GalaxyShape::SMALL.name().to_owned()
}

/// One seat's static identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatMeta {
    /// The engine faction id.
    pub faction: FactionId,
    /// The default display name (`Sovereign-N`). The name shown is the owner's display
    /// name when the seat has one — see `LiveMatch::seat_name`.
    pub name: String,
    /// Display colour.
    pub tint: &'static str,
    /// Who plays it.
    pub seat_type: SeatType,
}

/// The immutable facts of a match. Shared by the actor and every reader.
#[derive(Debug, Clone)]
pub struct MatchMeta {
    /// The game id.
    pub id: Uuid,
    /// The game id as it appears in URLs and STOMP destinations.
    pub game_id: String,
    /// The game seed.
    pub seed: i64,
    /// The balance profile the match runs under.
    pub profile: Arc<BalanceProfile>,
    /// Seats in faction-id order.
    pub seats: Vec<SeatMeta>,
    /// Neutral-space size.
    pub size: GalaxySize,
    /// The shape (size class) of the procedural galaxy the match is played in.
    pub shape: GalaxyShape,
    /// Tick cadence.
    pub tick_interval: Duration,
    /// The creator, when authenticated.
    pub created_by: Option<String>,
    /// Whether this is the demo match.
    pub demo: bool,
    /// Who may take a seat.
    pub join_policy: JoinPolicy,
    /// The invite secret (never serialised into a public payload).
    pub join_code: Option<String>,
    /// Lane network, adjacency and star positions.
    pub scene: MatchScene,
}

impl MatchMeta {
    /// Assembles the metadata from validated parts.
    #[must_use]
    pub fn new(
        id: Uuid,
        seed: i64,
        profile: Arc<BalanceProfile>,
        params: &MatchParams,
        seat_types: &[SeatType],
        size: GalaxySize,
        scene: MatchScene,
    ) -> Self {
        let seats = faction_ids(seat_types.len())
            .into_iter()
            .zip(seat_types)
            .enumerate()
            .map(|(index, (faction, seat_type))| SeatMeta {
                faction,
                name: super::names::default_name(index + 1),
                tint: tint_of(index),
                seat_type: *seat_type,
            })
            .collect();
        Self {
            id,
            game_id: id.to_string(),
            seed,
            profile,
            seats,
            size,
            shape: GalaxyShape::from_name(&params.galaxy_shape).unwrap_or_default(),
            tick_interval: Duration::from_millis(params.tick_interval_ms.max(1)),
            created_by: params.created_by.clone(),
            demo: params.demo,
            join_policy: params.join_policy,
            join_code: params.join_code.clone(),
            scene,
        }
    }

    /// The seat playing `faction`, if it is one.
    #[must_use]
    pub fn seat(&self, faction: &str) -> Option<&SeatMeta> {
        self.seats.iter().find(|s| s.faction.as_str() == faction)
    }

    /// The tint of `faction` (`None` for an unknown faction).
    #[must_use]
    pub fn tint(&self, faction: &FactionId) -> Option<&'static str> {
        self.seats
            .iter()
            .find(|s| &s.faction == faction)
            .map(|s| s.tint)
    }

    /// The faction ids, in seat order.
    #[must_use]
    pub fn faction_names(&self) -> Vec<String> {
        self.seats
            .iter()
            .map(|s| s.faction.as_str().to_owned())
            .collect()
    }
}

/// The tick a client sees for a stored match head: the tick the next resolution runs on
/// (= the number of resolved ticks past the first), or the concluding tick once concluded.
#[must_use]
pub fn public_tick(summary: &GameSummary) -> i64 {
    if summary.committed_ticks == 0 {
        summary.first_tick
    } else if matches!(summary.status, GameStatus::Concluded | GameStatus::Archived) {
        summary.tick
    } else {
        summary.tick + 1
    }
}

/// [`public_tick`] as spectators see it under a delay of `delay_ticks`: an unfinished match
/// is shown as it was that many resolved ticks ago; a finished one in full.
#[must_use]
pub fn delayed_public_tick(summary: &GameSummary, delay_ticks: u32) -> i64 {
    if matches!(summary.status, GameStatus::Concluded | GameStatus::Archived) {
        return public_tick(summary);
    }
    let visible = summary
        .committed_ticks
        .saturating_sub(i64::from(delay_ticks))
        .max(0);
    summary.first_tick + visible
}

/// The delay a summary reports: the configured one while the match can still be played,
/// `0` once it is over (nothing is held back any more).
#[must_use]
pub fn reported_delay(status: GameStatus, delay_ticks: u32) -> u32 {
    if matches!(status, GameStatus::Concluded | GameStatus::Archived) {
        0
    } else {
        delay_ticks
    }
}

// ---- wire DTOs ---------------------------------------------------------------------

/// `GameSummary` — the head of a match.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSummaryDto {
    /// The game id.
    pub game_id: String,
    /// The seed (within ±(2^53 − 1), so exact as a JSON number).
    pub game_seed: i64,
    /// Lifecycle status.
    pub status: &'static str,
    /// The current tick.
    pub tick: i64,
    /// Balance profile name.
    pub balance_profile: String,
    /// Faction ids in seat order.
    pub factions: Vec<String>,
    /// Neutral-space size (`SMALL` | `MEDIUM` | `LARGE`).
    pub size: String,
    /// Galaxy shape name — the `shape` of this match's tile URLs.
    pub galaxy_shape: &'static str,
    /// The galaxy's geometry, so a client needs no table of shapes.
    pub galaxy: GalaxyDto,
    /// Who may take a seat (`open` | `invite`).
    pub join_policy: &'static str,
    /// Whether the authenticated caller created the match (`false` for an anonymous
    /// caller). Per caller, never cached: it says nothing about anyone else.
    pub is_creator: bool,
    /// Whether the caller may start/pause/resume it (the creator or an operator).
    pub can_control: bool,
    /// Ticks by which everything public about this match lags its authoritative state
    /// (`spectator.delay_ticks`); `0` when it is live or over.
    pub spectator_delay_ticks: u32,
}

/// `201` body of `POST /api/games`: the summary plus, once, the invite secret.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedMatchDto {
    /// The new match.
    #[serde(flatten)]
    pub summary: GameSummaryDto,
    /// The join code of an `invite` match (absent for `open`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join_code: Option<String>,
}

/// `GET /api/games/{id}/access`: what the caller may do with a match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchAccessDto {
    /// The game id.
    pub game_id: String,
    /// `open` | `invite`.
    pub join_policy: &'static str,
    /// Whether a first-time attach is still possible (the match has not started).
    pub joinable: bool,
    /// Whether Sovereign configuration is frozen (first start until `CONCLUDED`).
    pub directives_locked: bool,
    /// Whether the caller created the match.
    pub is_creator: bool,
    /// Whether the caller may start/pause/resume it.
    pub can_control: bool,
    /// The invite secret — only for the creator or an operator of an `invite` match.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub join_code: Option<String>,
}

/// The geometry of a match's galaxy (`GameSummary.galaxy`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GalaxyDto {
    /// Shape name (`small` | `medium` | `large` | `colossal`).
    pub shape: &'static str,
    /// Galactic radius in galaxy units; the galaxy square is `[-rMax, rMax]^2`.
    pub r_max: f64,
    /// First tile level served as a star list (coarser levels are aggregates).
    pub star_list_min_level: u32,
    /// Deepest tile level served.
    pub max_level: u32,
    /// Expected number of stars in the whole galaxy (never counted).
    pub expected_stars: f64,
}

impl GalaxyDto {
    /// The geometry of `shape`.
    #[must_use]
    pub fn of(shape: GalaxyShape) -> Self {
        Self {
            shape: shape.name(),
            r_max: shape.r_max(),
            star_list_min_level: shape.star_list_min_level(),
            max_level: shape.max_level(),
            expected_stars: shape.expected_star_count(),
        }
    }
}

/// One row of the public reputation ledger.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReputationDto {
    /// The faction.
    pub faction_id: String,
    /// Its public reputation.
    pub reputation: f64,
}

/// One row of the leaderboard.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderboardEntryDto {
    /// 1-based rank.
    pub rank: usize,
    /// The faction.
    pub faction_id: String,
    /// Its config-weighted score.
    pub score: f64,
}

/// Public identity of a faction (name and colour).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactionIdentityDto {
    /// The faction.
    pub faction_id: String,
    /// Display name.
    pub name: String,
    /// Display colour (`#RRGGBB`).
    pub tint: &'static str,
}

/// `SpectatorView` — the strictly public state read.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpectatorViewDto {
    /// The game id.
    pub game_id: String,
    /// The current tick.
    pub tick: i64,
    /// Lifecycle status.
    pub status: &'static str,
    /// The public reputation ledger.
    pub reputations: Arc<Vec<ReputationDto>>,
    /// Names and colours of the factions.
    pub factions: Vec<FactionIdentityDto>,
    /// How the match is won and who is on course to win it.
    pub victory: VictoryDto,
}

/// The public victory rule of a match and the hold timers running on it
/// (`SpectatorView.victory`). The rule is balance-profile configuration; a hold is what
/// `VictoryImminent` already announced. Nothing here is private to a faction.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VictoryDto {
    /// The primary condition (`DOMINATION` | `ECONOMIC` | `DIPLOMATIC` | `SURVIVAL` |
    /// `WONDER` | `ASCENSION`).
    pub condition: &'static str,
    /// Whether the conditions are evaluated at all.
    pub enabled: bool,
    /// The primary condition's own thresholds, by balance-config key.
    pub thresholds: BTreeMap<&'static str, f64>,
    /// Ticks the primary condition must be kept before it wins (0: it wins when met).
    pub hold_ticks: i64,
    /// Tick at which the top-scored survivor wins regardless (0: no limit).
    pub hard_tick_limit: i64,
    /// Running holds, by kind. Empty when nobody is on course to win.
    pub holds: Vec<VictoryHoldDto>,
    /// The second condition that also wins (`victory.alternate`); absent when the profile
    /// names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alternate: Option<VictoryAlternateDto>,
}

/// The alternate victory condition: a second way to win, with its own thresholds and hold.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VictoryAlternateDto {
    /// The alternate condition (same names as `VictoryDto.condition`).
    pub condition: &'static str,
    /// Its thresholds, by balance-config key.
    pub thresholds: BTreeMap<&'static str, f64>,
    /// Ticks it must be kept before it wins (0: it wins when met).
    pub hold_ticks: i64,
}

/// One running hold timer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VictoryHoldDto {
    /// `CONDITION` (the primary condition), `ALTERNATE` (the alternate condition) or
    /// `INFLUENCE_TOP` (the economic lead).
    pub kind: String,
    /// The condition the hold is about (`DOMINATION`, `ECONOMIC`, ...).
    pub condition: &'static str,
    /// The factions holding it, by ascending id.
    pub holders: Vec<String>,
    /// The tick the hold started on.
    pub since_tick: i64,
    /// Ticks held so far, `0..=requiredTicks`.
    pub held_ticks: i64,
    /// Ticks this hold must reach to win (the hold's own rule, not the primary's).
    pub required_ticks: i64,
}

impl VictoryDto {
    /// The victory block of `state` under `profile`.
    #[must_use]
    pub fn of(state: &GameState, profile: &BalanceProfile) -> Self {
        let cfg = &profile.victory;
        // `state.tick` is the tick the next resolution runs on; the hold was last
        // confirmed on the one before it.
        let last_resolved = state.tick.saturating_sub(1);
        let holds = state
            .victory_holds
            .iter()
            .filter_map(|(kind, hold)| {
                let (condition, required) = victory::hold_rule(profile, kind)?;
                Some(VictoryHoldDto {
                    kind: kind.clone(),
                    condition: condition.name(),
                    holders: hold.holders.iter().map(|f| f.as_str().to_owned()).collect(),
                    since_tick: hold.since_tick,
                    held_ticks: last_resolved
                        .saturating_sub(hold.since_tick)
                        .clamp(0, required),
                    required_ticks: required,
                })
            })
            .collect();
        Self {
            condition: cfg.active.name(),
            enabled: cfg.condition_enabled,
            thresholds: victory::thresholds(profile, cfg.active),
            hold_ticks: victory::required_hold_ticks(profile),
            hard_tick_limit: i64::from(cfg.hard_tick_limit.max(0)),
            holds,
            alternate: cfg.alternate.map(|kind| VictoryAlternateDto {
                condition: kind.name(),
                thresholds: victory::thresholds(profile, kind),
                hold_ticks: victory::alternate_hold_ticks(profile).unwrap_or(0),
            }),
        }
    }
}

/// `LeaderboardResponse`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderboardDto {
    /// The game id.
    pub game_id: String,
    /// The current tick.
    pub tick: i64,
    /// Rank-1 first.
    pub entries: Arc<Vec<LeaderboardEntryDto>>,
}

/// One public event on the wire (`GET …/events`, replay frames and the live stream).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDto {
    /// The tick it resolved on.
    pub tick: i64,
    /// Emission order within the tick.
    pub seq: i32,
    /// The event type.
    #[serde(rename = "type")]
    pub event_type: String,
    /// The factions involved, in role order.
    pub parties: Value,
    /// The system concerned, if any.
    pub system_id: Value,
    /// The technology unlocked (`TechUnlocked` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tech_id: Option<Value>,
}

impl EventDto {
    /// The wire form of a stored event.
    #[must_use]
    pub fn from_stored(event: StoredEvent) -> Self {
        let mut payload = event.payload;
        let mut take = |key: &str| payload.get_mut(key).map(Value::take);
        Self {
            tick: event.tick,
            seq: event.seq,
            event_type: event.event_type,
            parties: take("parties").unwrap_or_else(|| Value::Array(Vec::new())),
            system_id: take("systemId").unwrap_or(Value::Null),
            tech_id: take("techId").filter(|v| !v.is_null()),
        }
    }
}

/// `EventsPage`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsPageDto {
    /// The game id.
    pub game_id: String,
    /// The inclusive lower bound that was applied.
    pub from_tick: i64,
    /// Events ordered by `(tick, seq)`.
    pub events: Vec<EventDto>,
    /// The cursor of the next page, or `-1` at the end of the log.
    pub next_from_tick: i64,
}

/// One row of `GET /api/games/{id}/factions`. Public information only.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactionRowDto {
    /// The faction.
    pub faction_id: String,
    /// Display name.
    pub name: String,
    /// Display colour.
    pub tint: &'static str,
    /// `SCRIPTED` | `AGGRESSIVE` | `LLM`.
    pub seat_type: &'static str,
    /// `ACTIVE` | `ELIMINATED`.
    pub status: &'static str,
    /// Config-weighted score.
    pub score: f64,
    /// 1-based rank.
    pub rank: usize,
    /// Systems controlled.
    pub systems: usize,
    /// Whether a principal has attached a Sovereign configuration to the seat.
    pub configured: bool,
}

/// One active system in the overlay.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlaySystemDto {
    /// The system id (`sys-<starId>`).
    pub system_id: String,
    /// The star behind it: the unsigned decimal string equal to a tile star's `localId`.
    pub star_id: String,
    /// Galactic x.
    pub x: f64,
    /// Galactic y.
    pub y: f64,
    /// The owning faction, or `null` when unowned.
    pub owner: Option<String>,
    /// The owner's colour, or `null`.
    pub tint: Option<&'static str>,
    /// Whether hostile forces face each other here.
    pub contested: bool,
    /// Factions with at least one fleet stationed here (presence only, never composition).
    pub fleets: Vec<String>,
    /// Active trade routes touching the system.
    pub routes: Vec<OverlayRouteDto>,
    /// Whether a route touching the system is blockaded.
    pub blockaded: bool,
}

/// The far end of a route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayRouteDto {
    /// The system at the other end.
    pub to_system_id: String,
}

/// A blockaded system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockadeDto {
    /// The system.
    pub system_id: String,
}

/// An axis-aligned box in galaxy units.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BboxDto {
    /// West edge.
    pub min_x: f64,
    /// South edge.
    pub min_y: f64,
    /// East edge.
    pub max_x: f64,
    /// North edge.
    pub max_y: f64,
}

impl BboxDto {
    /// Whether the point lies inside (edges inclusive).
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

/// `GET /api/galaxy/{gameId}/overlay`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayDto {
    /// The game id.
    pub game_id: String,
    /// The overlay revision reflected (the number of resolved ticks).
    pub as_of_tick: i64,
    /// The lower bound that was applied (`0` = full snapshot).
    pub since_tick: i64,
    /// The box that was applied (corners normalised).
    pub bbox: BboxDto,
    /// Systems in the box whose public state changed after `sinceTick`.
    pub systems: Vec<Arc<OverlaySystemDto>>,
    /// Every currently blockaded system in the box (always complete, never a diff).
    pub blockades: Vec<BlockadeDto>,
}

// ---- overlay index -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct OverlayEntry {
    record: Arc<OverlaySystemDto>,
    /// The overlay revision at which `record` last changed.
    changed_at: i64,
}

/// The public overlay of one match plus, per system, the revision it last changed at — what
/// makes `sinceTick` a real diff (including systems that reverted to unowned).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OverlayIndex {
    revision: i64,
    systems: BTreeMap<SystemId, OverlayEntry>,
}

impl OverlayIndex {
    /// The index of a freshly loaded state: everything counts as changed at `revision`.
    #[must_use]
    pub fn initial(meta: &MatchMeta, state: &GameState, revision: i64) -> Self {
        Self::default().advance(meta, state, revision).0
    }

    /// The revision this index reflects.
    #[must_use]
    pub fn revision(&self) -> i64 {
        self.revision
    }

    /// The index after `state` at `revision`, and the ids of the systems whose public
    /// overlay state differs from this index (ascending).
    #[must_use]
    pub fn advance(
        &self,
        meta: &MatchMeta,
        state: &GameState,
        revision: i64,
    ) -> (Self, Vec<String>) {
        let records = overlay_records(meta, state);
        let mut systems = BTreeMap::new();
        let mut changed = Vec::new();
        for (id, record) in records {
            let entry = match self.systems.get(&id) {
                Some(previous) if *previous.record == record => previous.clone(),
                _ => {
                    changed.push(id.as_str().to_owned());
                    OverlayEntry {
                        record: Arc::new(record),
                        changed_at: revision,
                    }
                }
            };
            systems.insert(id, entry);
        }
        // A system that left the active set keeps a tombstone-like entry with no owner and
        // no activity, so a diff reader learns it reverted.
        for (id, previous) in &self.systems {
            if systems.contains_key(id) {
                continue;
            }
            let cleared = OverlaySystemDto {
                owner: None,
                tint: None,
                contested: false,
                fleets: Vec::new(),
                routes: Vec::new(),
                blockaded: false,
                ..(*previous.record).clone()
            };
            let entry = if *previous.record == cleared {
                previous.clone()
            } else {
                changed.push(id.as_str().to_owned());
                OverlayEntry {
                    record: Arc::new(cleared),
                    changed_at: revision,
                }
            };
            systems.insert(id.clone(), entry);
        }
        changed.sort();
        (Self { revision, systems }, changed)
    }

    /// The overlay inside `bbox`, limited to systems changed after `since_tick`
    /// (`since_tick <= 0` ⇒ everything).
    #[must_use]
    pub fn query(&self, game_id: &str, bbox: BboxDto, since_tick: i64) -> OverlayDto {
        let since_tick = since_tick.max(0);
        let in_box = || {
            self.systems
                .values()
                .filter(move |e| bbox.contains(e.record.x, e.record.y))
        };
        OverlayDto {
            game_id: game_id.to_owned(),
            as_of_tick: self.revision,
            since_tick,
            bbox,
            systems: in_box()
                .filter(|e| since_tick == 0 || e.changed_at > since_tick)
                .map(|e| Arc::clone(&e.record))
                .collect(),
            blockades: in_box()
                .filter(|e| e.record.blockaded)
                .map(|e| BlockadeDto {
                    system_id: e.record.system_id.clone(),
                })
                .collect(),
        }
    }

    /// Whether `star` is an active system of this match (the tiles' `ActiveSystemIndex`).
    #[must_use]
    pub fn contains_star(&self, star_id: &str) -> bool {
        self.systems.values().any(|e| e.record.star_id == star_id)
    }
}

/// The public overlay record of every active system of `state`.
fn overlay_records(meta: &MatchMeta, state: &GameState) -> BTreeMap<SystemId, OverlaySystemDto> {
    let mut fleets: BTreeMap<&SystemId, Vec<&FactionId>> = BTreeMap::new();
    for fleet in state.fleets.values() {
        if let Some(location) = &fleet.location {
            let present = fleets.entry(location).or_default();
            if !present.contains(&&fleet.owner) {
                present.push(&fleet.owner);
            }
        }
    }
    let mut routes: BTreeMap<&SystemId, Vec<&SystemId>> = BTreeMap::new();
    let mut blockaded: Vec<&SystemId> = Vec::new();
    for route in state.routes.values() {
        match route.status {
            RouteStatus::Active => {
                routes
                    .entry(&route.system_a)
                    .or_default()
                    .push(&route.system_b);
                routes
                    .entry(&route.system_b)
                    .or_default()
                    .push(&route.system_a);
            }
            RouteStatus::Blockaded => {
                routes
                    .entry(&route.system_a)
                    .or_default()
                    .push(&route.system_b);
                routes
                    .entry(&route.system_b)
                    .or_default()
                    .push(&route.system_a);
                blockaded.push(&route.system_a);
                blockaded.push(&route.system_b);
            }
            _ => {}
        }
    }

    state
        .systems
        .iter()
        .map(|(id, system)| {
            let mut present: Vec<&FactionId> = fleets.get(id).cloned().unwrap_or_default();
            present.sort();
            let hostile_to_owner = system
                .owner
                .as_ref()
                .is_some_and(|owner| present.iter().any(|f| state.at_war(owner, f)));
            let hostile_fleets = present
                .iter()
                .enumerate()
                .any(|(i, a)| present[i + 1..].iter().any(|b| state.at_war(a, b)));
            let mut far_ends: Vec<String> = routes
                .get(id)
                .map(|ends| ends.iter().map(|s| s.as_str().to_owned()).collect())
                .unwrap_or_default();
            far_ends.sort();
            far_ends.dedup();
            let point = meta.scene.points.get(id);
            let star_id = point.map_or_else(
                || {
                    stellar_orchestrator::SystemAddress::to_star_id(id)
                        .map(|star| star.to_unsigned_string())
                        .unwrap_or_default()
                },
                |p| p.star.to_unsigned_string(),
            );
            let record = OverlaySystemDto {
                system_id: id.as_str().to_owned(),
                star_id,
                x: point.map_or(0.0, |p| p.x),
                y: point.map_or(0.0, |p| p.y),
                owner: system.owner.as_ref().map(|o| o.as_str().to_owned()),
                tint: system.owner.as_ref().and_then(|o| meta.tint(o)),
                contested: hostile_to_owner || hostile_fleets,
                fleets: present.iter().map(|f| f.as_str().to_owned()).collect(),
                routes: far_ends
                    .into_iter()
                    .map(|to_system_id| OverlayRouteDto { to_system_id })
                    .collect(),
                blockaded: blockaded.contains(&id),
            };
            (id.clone(), record)
        })
        .collect()
}

// ---- the published read snapshot -----------------------------------------------------

/// Public standing of one faction (the stable part of a `/factions` row).
#[derive(Debug, Clone, PartialEq)]
pub struct Standing {
    /// The faction.
    pub faction: FactionId,
    /// Score.
    pub score: f64,
    /// 1-based rank.
    pub rank: usize,
    /// Systems controlled.
    pub systems: usize,
    /// Whether it has been eliminated.
    pub eliminated: bool,
}

/// The immutable snapshot of a match that every REST read is served from. The actor swaps
/// in a new one only after the tick it reflects has been committed.
#[derive(Debug, Clone)]
pub struct PublishedMatch {
    /// Lifecycle status (the game row is the authority; this mirrors it).
    pub status: GameStatus,
    /// The current tick: the tick the next resolution runs on, or the concluding tick.
    pub tick: i64,
    /// Ticks resolved and committed so far.
    pub resolved_ticks: i64,
    /// The last resolved tick, if any.
    pub last_resolved_tick: Option<i64>,
    /// Canonical hash of the state as it was committed for `last_resolved_tick` (or of the
    /// stored initial state).
    pub state_hash: String,
    /// The store's optimistic-lock version this snapshot corresponds to.
    pub version: i64,
    /// The authoritative state (server-internal: never serialised to a client).
    pub state: Arc<GameState>,
    /// Negotiation messages awaiting delivery in the next tick (server-internal).
    pub inbox: Arc<Inbox>,
    /// The leaderboard, rank-1 first.
    pub leaderboard: Arc<Vec<LeaderboardEntryDto>>,
    /// The public reputation ledger.
    pub reputations: Arc<Vec<ReputationDto>>,
    /// Per-faction public standing, in seat order.
    pub standings: Arc<Vec<Standing>>,
    /// The public overlay.
    pub overlay: Arc<OverlayIndex>,
}

/// The inputs of [`PublishedMatch::derive`] that are not derived from the state.
#[derive(Debug, Clone)]
pub struct Head {
    /// Lifecycle status.
    pub status: GameStatus,
    /// Ticks committed so far.
    pub resolved_ticks: i64,
    /// The last resolved tick.
    pub last_resolved_tick: Option<i64>,
    /// Hash of the committed state.
    pub state_hash: String,
    /// Store version.
    pub version: i64,
}

impl PublishedMatch {
    /// Derives the snapshot of `state` (CPU-bound: scoring and the overlay diff; call it on
    /// the blocking pool). Returns the snapshot and the systems whose overlay changed
    /// relative to `previous`.
    #[must_use]
    pub fn derive(
        meta: &MatchMeta,
        head: Head,
        state: Arc<GameState>,
        inbox: Arc<Inbox>,
        previous: Option<&OverlayIndex>,
    ) -> (Self, Vec<String>) {
        let ranked = Scoring::rank(&state, &meta.profile);
        let leaderboard: Vec<LeaderboardEntryDto> = ranked
            .iter()
            .enumerate()
            .map(|(index, entry)| LeaderboardEntryDto {
                rank: index + 1,
                faction_id: entry.faction.as_str().to_owned(),
                score: entry.score,
            })
            .collect();
        let reputations = state
            .factions
            .values()
            .map(|f| ReputationDto {
                faction_id: f.id.as_str().to_owned(),
                reputation: f.reputation,
            })
            .collect();
        let standings = meta
            .seats
            .iter()
            .map(|seat| {
                let ranked_at = ranked.iter().position(|e| e.faction == seat.faction);
                Standing {
                    faction: seat.faction.clone(),
                    score: ranked_at.map_or(0.0, |i| ranked[i].score),
                    rank: ranked_at.map_or(ranked.len() + 1, |i| i + 1),
                    systems: scoring::systems_controlled(&state, &seat.faction),
                    eliminated: victory::is_eliminated(&state, &seat.faction),
                }
            })
            .collect();
        let revision = head.resolved_ticks;
        let (overlay, changed) = match previous {
            Some(previous) => previous.advance(meta, &state, revision),
            None => (OverlayIndex::initial(meta, &state, revision), Vec::new()),
        };
        let published = Self {
            status: head.status,
            tick: state.tick,
            resolved_ticks: head.resolved_ticks,
            last_resolved_tick: head.last_resolved_tick,
            state_hash: head.state_hash,
            version: head.version,
            state,
            inbox,
            leaderboard: Arc::new(leaderboard),
            reputations: Arc::new(reputations),
            standings: Arc::new(standings),
            overlay: Arc::new(overlay),
        };
        (published, changed)
    }

    /// This snapshot with another lifecycle status and store version (pause/resume).
    #[must_use]
    pub fn with_status(&self, status: GameStatus, version: i64) -> Self {
        Self {
            status,
            version,
            ..self.clone()
        }
    }

    /// The `GameSummary` of this snapshot, reporting a spectator delay of `delay_ticks`.
    #[must_use]
    pub fn summary(&self, meta: &MatchMeta, delay_ticks: u32) -> GameSummaryDto {
        GameSummaryDto {
            game_id: meta.game_id.clone(),
            game_seed: meta.seed,
            status: self.status.name(),
            tick: self.tick,
            balance_profile: meta.profile.name.clone(),
            factions: meta.faction_names(),
            size: meta.size.name().to_owned(),
            galaxy_shape: meta.shape.name(),
            galaxy: GalaxyDto::of(meta.shape),
            join_policy: meta.join_policy.name(),
            // Filled per caller by `MatchService::summary_for`.
            is_creator: false,
            can_control: false,
            spectator_delay_ticks: reported_delay(self.status, delay_ticks),
        }
    }

    /// The public `SpectatorView`; `name_of` resolves a seat's display name.
    #[must_use]
    pub fn spectator(
        &self,
        meta: &MatchMeta,
        name_of: impl Fn(&SeatMeta) -> String,
    ) -> SpectatorViewDto {
        SpectatorViewDto {
            game_id: meta.game_id.clone(),
            tick: self.tick,
            status: self.status.name(),
            reputations: Arc::clone(&self.reputations),
            factions: meta
                .seats
                .iter()
                .map(|seat| FactionIdentityDto {
                    faction_id: seat.faction.as_str().to_owned(),
                    name: name_of(seat),
                    tint: seat.tint,
                })
                .collect(),
            victory: VictoryDto::of(&self.state, &meta.profile),
        }
    }

    /// The leaderboard response.
    #[must_use]
    pub fn leaderboard(&self, meta: &MatchMeta) -> LeaderboardDto {
        LeaderboardDto {
            game_id: meta.game_id.clone(),
            tick: self.tick,
            entries: Arc::clone(&self.leaderboard),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matches::bootstrap;
    use stellar_engine::state::VictoryHold;

    fn profile() -> BalanceProfile {
        BalanceProfile::embedded("small-default").expect("embedded profile")
    }

    #[test]
    fn victory_block_states_the_rule_of_the_profile() {
        let profile = profile();
        let state = bootstrap::build(7, 2, &profile, GalaxySize::Small)
            .expect("builds")
            .state;
        let victory = VictoryDto::of(&state, &profile);
        assert_eq!(victory.condition, profile.victory.active.name());
        assert_eq!(victory.enabled, profile.victory.condition_enabled);
        assert_eq!(
            victory.thresholds.get("systemPct").copied(),
            Some(profile.victory.domination.system_pct)
        );
        assert_eq!(victory.thresholds.len(), 1, "only the active condition");
        assert_eq!(
            victory.hold_ticks,
            i64::from(profile.victory.domination.hold_ticks)
        );
        assert_eq!(
            victory.hard_tick_limit,
            i64::from(profile.victory.hard_tick_limit)
        );
        assert!(victory.holds.is_empty());
    }

    #[test]
    fn hold_progress_counts_resolved_ticks_and_never_exceeds_the_requirement() {
        let profile = profile();
        let required = i64::from(profile.victory.domination.hold_ticks);
        let mut state = bootstrap::build(7, 2, &profile, GalaxySize::Small)
            .expect("builds")
            .state;
        let holder = state.factions.keys().next().expect("a faction").clone();
        state.victory_holds.insert(
            VictoryHold::CONDITION.to_owned(),
            VictoryHold {
                holders: vec![holder.clone()],
                since_tick: 10,
            },
        );
        // The hold started on tick 10; the state is about to resolve tick 16, so ticks
        // 10..=15 are resolved: five ticks past the start.
        state.tick = 16;
        let hold = &VictoryDto::of(&state, &profile).holds[0];
        assert_eq!(hold.kind, "CONDITION");
        assert_eq!(hold.holders, vec![holder.as_str().to_owned()]);
        assert_eq!((hold.since_tick, hold.held_ticks), (10, 5));
        assert_eq!(hold.required_ticks, required);

        state.tick = 10 + required + 50;
        assert_eq!(
            VictoryDto::of(&state, &profile).holds[0].held_ticks,
            required
        );
        // The tick the hold starts on (published as the next tick) has held nothing yet.
        state.tick = 11;
        assert_eq!(VictoryDto::of(&state, &profile).holds[0].held_ticks, 0);
    }

    #[test]
    fn the_alternate_condition_and_each_holds_own_rule_are_published() {
        let profile = profile();
        assert_eq!(
            profile.victory.alternate.map(|k| k.name()),
            Some("ECONOMIC")
        );
        let mut state = bootstrap::build(7, 2, &profile, GalaxySize::Small)
            .expect("builds")
            .state;
        let holder = state.factions.keys().next().expect("a faction").clone();
        for kind in [VictoryHold::CONDITION, VictoryHold::INFLUENCE_TOP] {
            state.victory_holds.insert(
                kind.to_owned(),
                VictoryHold {
                    holders: vec![holder.clone()],
                    since_tick: 10,
                },
            );
        }
        state.tick = 90;
        let dto = VictoryDto::of(&state, &profile);
        let alternate = dto.alternate.as_ref().expect("the alternate");
        assert_eq!(alternate.condition, "ECONOMIC");
        assert_eq!(alternate.hold_ticks, 0);
        assert_eq!(alternate.thresholds["influenceTarget"], 1500.0);
        assert_eq!(alternate.thresholds["orTopForTicks"], 100.0);
        assert_eq!(alternate.thresholds["orTopMinShare"], 0.3);
        // The primary keeps its own block.
        assert_eq!((dto.condition, dto.hold_ticks), ("DOMINATION", 65));
        assert_eq!(dto.thresholds["systemPct"], 0.55);
        // Each hold is measured against its own rule: 79 resolved ticks are a finished
        // domination hold (65) but only 79 of the Influence lead's 100.
        let hold = |kind: &str| dto.holds.iter().find(|h| h.kind == kind).expect("hold");
        let primary = hold(VictoryHold::CONDITION);
        assert_eq!(
            (
                primary.condition,
                primary.held_ticks,
                primary.required_ticks
            ),
            ("DOMINATION", 65, 65)
        );
        let lead = hold(VictoryHold::INFLUENCE_TOP);
        assert_eq!(
            (lead.condition, lead.held_ticks, lead.required_ticks),
            ("ECONOMIC", 79, 100)
        );
        let json = serde_json::to_value(&dto).expect("serialises");
        assert_eq!(json["alternate"]["condition"], "ECONOMIC");
        assert_eq!(json["holds"][1]["requiredTicks"], 100);

        // An alternate with a hold of its own reports that hold, not the primary's.
        let mut swapped = profile.clone();
        swapped.victory.active = stellar_engine::config::VictoryKind::Economic;
        swapped.victory.alternate = Some(stellar_engine::config::VictoryKind::Domination);
        state.victory_holds.insert(
            VictoryHold::ALTERNATE.to_owned(),
            VictoryHold {
                holders: vec![holder],
                since_tick: 80,
            },
        );
        let dto = VictoryDto::of(&state, &swapped);
        assert_eq!(dto.hold_ticks, 0, "the Influence target has no hold");
        let alternate = dto
            .holds
            .iter()
            .find(|h| h.kind == "ALTERNATE")
            .expect("hold");
        assert_eq!(
            (
                alternate.condition,
                alternate.held_ticks,
                alternate.required_ticks
            ),
            ("DOMINATION", 9, 65)
        );
        assert_eq!(dto.alternate.expect("alternate").hold_ticks, 65);

        // No alternate: the block is absent and a stale ALTERNATE record is not listed.
        let mut single = profile;
        single.victory.alternate = None;
        let dto = VictoryDto::of(&state, &single);
        assert!(dto.alternate.is_none());
        assert!(dto.holds.iter().all(|h| h.kind != "ALTERNATE"));
        assert!(
            serde_json::to_value(&dto)
                .expect("json")
                .get("alternate")
                .is_none()
        );
    }
}
