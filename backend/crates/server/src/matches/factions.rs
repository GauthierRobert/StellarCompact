//! Sovereign configuration and seat ownership: attach, read (redacted for non-owners),
//! patch, "my games", the public faction list and the owner-only world view.
//!
//! The owner of a seat is always the *verified* request principal — never a value from a
//! request body or query string.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stellar_agent::{
    chat::ModelTier,
    prompt::{SovereignConfig, SovereignDraft},
};
use stellar_orchestrator::{WorldView, WorldViewBuilder};
use uuid::Uuid;

use super::{
    model::{FactionRowDto, JoinPolicy, MatchMeta, delayed_public_tick},
    names::{self, NameError},
    seats::{SeatType, sovereign_config},
    service::{
        LiveMatch, MatchService, blocking, directives_locked, has_started, parse_game_id,
        store_error,
    },
    store::{FactionConfig, MAX_SEATS_PAGE, SeatName, SeatWrite, StoreConflict, StoreError},
};
use crate::{error::ApiError, telemetry::constant_time_eq};

const DIRECTIVES_LOCKED: &str = "a Sovereign's configuration is frozen from the first start of \
                                 its match until the match is concluded";

const NAME_LOCKED: &str = "displayName: a Sovereign can only be named before its match first \
                           starts";

/// What a request asks of a seat's display name.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NameChange {
    /// `displayName` absent: leave it as it is.
    #[default]
    Keep,
    /// `displayName: null` (or blank): back to the default `Sovereign-N`.
    Clear,
    /// `displayName: "…"`: untrusted text, validated by [`names::validate`].
    Set(String),
}

impl<'de> Deserialize<'de> for NameChange {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Only reached when the field is present: `null` clears, a string sets.
        Ok(match Option::<String>::deserialize(deserializer)? {
            None => Self::Clear,
            Some(name) => Self::Set(name),
        })
    }
}

/// A refused display name as a response: `400` for a name that is not acceptable, `409`
/// for one another seat holds. The detail starts with `displayName:` so a client can show
/// it next to the field.
fn name_error(error: NameError) -> ApiError {
    let detail = format!("displayName: {error} [{}]", error.code());
    match error {
        NameError::Taken => ApiError::conflict(detail),
        _ => ApiError::bad_request(detail),
    }
}

/// The 1-based number of a seat (`Sovereign-N`), `0` when it is not a seat of the match.
fn seat_number(meta: &MatchMeta, seat_id: &str) -> usize {
    meta.seats
        .iter()
        .position(|seat| seat.faction.as_str() == seat_id)
        .map_or(0, |index| index + 1)
}

/// Validates a requested name for `seat_id` against the rules and the other seats' names.
/// `Ok(None)`: the seat goes back to its default name.
fn checked_name(
    meta: &MatchMeta,
    rows: &[FactionConfig],
    seat_id: &str,
    raw: &str,
    reserved_words: &[String],
) -> Result<Option<SeatName>, NameError> {
    // A blank name means "no name", like `null`.
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let Some(valid) = names::validate(raw, seat_number(meta, seat_id), reserved_words)? else {
        return Ok(None);
    };
    let others = rows
        .iter()
        .filter(|row| row.seat_id != seat_id)
        .filter_map(|row| row.display_name.as_deref());
    if names::taken(&valid.key, others) {
        return Err(NameError::Taken);
    }
    Ok(Some(SeatName {
        name: valid.name,
        key: valid.key,
    }))
}

/// `POST /api/games/{id}/factions` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachedDto {
    /// The globally unique seat handle `gameId:seatId`.
    pub faction_id: String,
    /// The game.
    pub game_id: String,
    /// The seat within the game.
    pub seat_id: String,
    /// The name the seat is shown under (its display name, else `Sovereign-N`).
    pub name: String,
    /// The owner's display name; `null` while the seat uses its default name.
    pub display_name: Option<String>,
}

/// `FactionConfigView`. The sensitive fields are populated only for the seat's owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactionConfigViewDto {
    /// The seat handle `gameId:seatId`.
    pub faction_id: String,
    /// The game.
    pub game_id: String,
    /// The seat within the game.
    pub seat_id: String,
    /// Whether a principal has attached a configuration to the seat.
    pub configured: bool,
    /// Whether the requester is the seat's owner.
    pub owner: bool,
    /// The name the seat is shown under (public): its display name, else `Sovereign-N`.
    pub name: String,
    /// The owner's display name (public); `null` while the seat uses its default name.
    pub display_name: Option<String>,
    /// Owner-only.
    pub persona: Option<String>,
    /// Owner-only (empty otherwise).
    pub goals: Vec<String>,
    /// Owner-only (empty otherwise).
    pub hard_constraints: Vec<String>,
    /// Owner-only.
    pub model_tier: Option<&'static str>,
}

/// `PATCH /api/factions/{id}` body: only present fields are applied.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DirectivesPatch {
    /// A built-in persona preset.
    pub persona_preset: Option<String>,
    /// Free persona text (wins over the preset).
    pub custom_persona: Option<String>,
    /// Replacement goals.
    pub goals: Option<Vec<String>>,
    /// Replacement hard constraints.
    pub hard_constraints: Option<Vec<String>>,
    /// Replacement orchestration tier.
    pub model_tier: Option<ModelTier>,
    /// The display name: absent keeps it, `null` clears it, a string sets it.
    pub display_name: NameChange,
}

/// One row of `GET /api/me/games`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MyGameDto {
    /// The game.
    pub game_id: String,
    /// The seat handle `gameId:seatId`.
    pub faction_id: String,
    /// The seat within the game.
    pub seat_id: String,
    /// The name the seat is shown under (its display name, else `Sovereign-N`).
    pub name: String,
    /// Lifecycle status.
    pub status: &'static str,
    /// The current tick.
    pub tick: i64,
    /// The seed.
    pub game_seed: i64,
    /// Balance profile name.
    pub balance_profile: String,
    /// Seats in the match.
    pub faction_count: u64,
}

/// `GET /api/me/games` response.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MyGamesDto {
    /// The caller.
    pub username: String,
    /// The games the caller owns a seat in, ascending by game id.
    pub games: Vec<MyGameDto>,
}

fn handle(game_id: &str, seat_id: &str) -> String {
    format!("{game_id}:{seat_id}")
}

/// Splits a `gameId:seatId` handle.
fn parse_handle(faction_id: &str) -> Result<(Uuid, &str), ApiError> {
    let not_found = || ApiError::not_found("no such faction");
    let (game, seat) = faction_id.split_once(':').ok_or_else(not_found)?;
    let id = Uuid::parse_str(game).map_err(|_| not_found())?;
    if seat.is_empty() {
        return Err(not_found());
    }
    Ok((id, seat))
}

fn view(
    meta: &MatchMeta,
    row: &FactionConfig,
    default_tier: ModelTier,
    requester: Option<&str>,
) -> FactionConfigViewDto {
    let game_id = row.game_id.to_string();
    let is_owner = requester.is_some() && row.owner_principal.as_deref() == requester;
    let config = is_owner.then(|| sovereign_config(Some(row), default_tier));
    FactionConfigViewDto {
        faction_id: handle(&game_id, &row.seat_id),
        game_id,
        seat_id: row.seat_id.clone(),
        configured: row.owner_principal.is_some(),
        owner: is_owner,
        name: row
            .display_name
            .clone()
            .unwrap_or_else(|| names::default_name(seat_number(meta, &row.seat_id))),
        display_name: row.display_name.clone(),
        persona: config.as_ref().map(|c| c.persona().to_owned()),
        goals: config
            .as_ref()
            .map(|c| c.goals().to_vec())
            .unwrap_or_default(),
        hard_constraints: config
            .as_ref()
            .map(|c| c.hard_constraints().to_vec())
            .unwrap_or_default(),
        model_tier: config.as_ref().map(|c| c.model_tier().as_str()),
    }
}

fn write_of(row: &FactionConfig, config: &SovereignConfig) -> SeatWrite {
    SeatWrite {
        game_id: row.game_id,
        seat_id: row.seat_id.clone(),
        persona: config.persona().to_owned(),
        goals: Value::from(config.goals().to_vec()),
        hard_constraints: Value::from(config.hard_constraints().to_vec()),
        model_tier: config.model_tier().as_str().to_owned(),
        seat_type: row.seat_type.clone(),
    }
}

impl MatchService {
    fn default_tier(&self) -> ModelTier {
        self.agents().models().default_tier()
    }

    /// Attaches a Sovereign configuration to a seat and binds `principal` as its owner.
    /// The caller's existing seat is updated; otherwise a free `LLM` seat is preferred, then
    /// any free seat.
    ///
    ///
    /// Who may take a seat is the match's join policy; when is "before it first starts". Both
    /// are decided under the match's control lock, so a `start` cannot slip in between the
    /// check and the claim, and a running seat never changes hands or configuration.
    ///
    /// # Errors
    /// `400` for an over-long configuration, `403` when the join policy refuses the caller or
    /// no seat is free, `404` for an unknown match, `409` once the match has started.
    pub async fn attach(
        &self,
        game_id: &str,
        principal: &str,
        draft: SovereignDraft,
        join_code: Option<&str>,
        display_name: NameChange,
    ) -> Result<AttachedDto, ApiError> {
        let (live, _control) = self.with_control(parse_game_id(game_id)?).await?;
        let explicit_tier = draft.model_tier;
        let config = SovereignConfig::try_from_draft(draft)
            .map_err(|e| ApiError::bad_request(e.to_string()))?
            .with_model_tier(explicit_tier.unwrap_or_else(|| self.default_tier()));
        let store = self.store();
        let id = live.meta.id;

        let rows = store.seats(id).await.map_err(store_error)?;
        let owned = rows
            .iter()
            .find(|row| row.owner_principal.as_deref() == Some(principal));
        let already_owns = owned.is_some();
        let head = store.get(id).await.map_err(store_error)?;
        let reserved = &self.deps().settings.names.reserved_words;
        // A name is checked before anything is written.
        let mut name_write: Option<Option<SeatName>> = None;
        match (&display_name, owned) {
            (NameChange::Keep, _) => {}
            (NameChange::Clear, _) => name_write = Some(None),
            (NameChange::Set(raw), Some(seat)) => {
                let checked = checked_name(&live.meta, &rows, &seat.seat_id, raw, reserved)
                    .map_err(name_error)?;
                name_write = Some(checked);
            }
            (NameChange::Set(raw), None) => {
                // The seat is not known yet, so no default name is "this seat's own":
                // anything that looks like one is refused before a seat is claimed.
                name_write =
                    Some(checked_name(&live.meta, &rows, "", raw, reserved).map_err(name_error)?);
            }
        }
        // Names are fixed once the match has started — and stay fixed after it concludes.
        if let (Some(seat), Some(write)) = (owned, &name_write)
            && has_started(&head)
            && write.as_ref().map(|n| n.name.as_str()) != seat.display_name.as_deref()
        {
            return Err(ApiError::conflict(NAME_LOCKED));
        }
        if already_owns {
            if directives_locked(&head) {
                return Err(ApiError::conflict(DIRECTIVES_LOCKED));
            }
        } else {
            let invited = match live.meta.join_policy {
                JoinPolicy::Open => true,
                JoinPolicy::Invite => {
                    live.meta.created_by.as_deref() == Some(principal)
                        || matches!(
                            (&live.meta.join_code, join_code),
                            (Some(expected), Some(given))
                                if constant_time_eq(expected.as_bytes(), given.trim().as_bytes())
                        )
                }
            };
            if !invited {
                metrics::counter!("seat_claims_refused_total", "reason" => "join_policy")
                    .increment(1);
                return Err(ApiError::forbidden(
                    "this match is invite-only: a valid join code from its creator is required",
                ));
            }
            if has_started(&head) {
                return Err(ApiError::conflict(
                    "this match has already started; seats can only be taken before the first start",
                ));
            }
        }
        let llm = SeatType::Llm.name();
        let claimed = match store
            .claim_free_seat(id, principal, Some(llm))
            .await
            .map_err(store_error)?
        {
            Some(seat) => Some(seat),
            None => store
                .claim_free_seat(id, principal, None)
                .await
                .map_err(store_error)?,
        };
        let Some(seat) = claimed else {
            return Err(ApiError::forbidden("this match has no free seat"));
        };
        let mut written = store
            .upsert_seat(write_of(&seat, &config))
            .await
            .map_err(store_error)?;
        if let Some(write) = name_write
            && write.as_ref().map(|n| n.name.as_str()) != written.display_name.as_deref()
        {
            written = self.write_name(&live, &written.seat_id, write).await?;
        }
        if self
            .deps()
            .ownership
            .bind(principal, &live.meta.game_id, &written.seat_id)
            .is_err()
        {
            return Err(ApiError::unauthorized("authentication is required"));
        }
        tracing::info!(game_id = %live.meta.game_id, seat = %written.seat_id, "Sovereign configuration attached");
        Ok(AttachedDto {
            faction_id: handle(&live.meta.game_id, &written.seat_id),
            game_id: live.meta.game_id.clone(),
            name: written
                .display_name
                .clone()
                .unwrap_or_else(|| names::default_name(seat_number(&live.meta, &written.seat_id))),
            display_name: written.display_name,
            seat_id: written.seat_id,
        })
    }

    /// Stores a seat's display name and mirrors it into the match in memory. The store is
    /// the last word on uniqueness (two server processes, or a writer racing this one).
    async fn write_name(
        &self,
        live: &LiveMatch,
        seat_id: &str,
        name: Option<SeatName>,
    ) -> Result<FactionConfig, ApiError> {
        let written = match self
            .store()
            .set_display_name(live.meta.id, seat_id, name)
            .await
        {
            Ok(written) => written,
            Err(StoreError::Conflict(StoreConflict::DisplayNameTaken)) => {
                return Err(name_error(NameError::Taken));
            }
            Err(other) => return Err(store_error(other)),
        };
        live.set_seat_name(seat_id, written.display_name.clone());
        Ok(written)
    }

    async fn seat_row(
        &self,
        faction_id: &str,
    ) -> Result<(std::sync::Arc<LiveMatch>, FactionConfig), ApiError> {
        let (id, seat_id) = parse_handle(faction_id)?;
        let live = match self.entry(id).await {
            Ok(live) => live,
            Err(ApiError::NotFound(_)) => return Err(ApiError::not_found("no such faction")),
            Err(other) => return Err(other),
        };
        let row = self
            .store()
            .seat(id, seat_id)
            .await
            .map_err(store_error)?
            .ok_or_else(|| ApiError::not_found("no such faction"))?;
        Ok((live, row))
    }

    /// The configuration view of a seat, redacted unless `requester` owns it.
    ///
    /// # Errors
    /// `404` for an unknown handle.
    pub async fn faction_view(
        &self,
        faction_id: &str,
        requester: Option<&str>,
    ) -> Result<FactionConfigViewDto, ApiError> {
        let (live, row) = self.seat_row(faction_id).await?;
        Ok(view(&live.meta, &row, self.default_tier(), requester))
    }

    /// Applies the present fields of `patch` to a seat's standing directives.
    ///
    /// # Errors
    /// `401` without a principal, `403` for a non-owner, `404` for an unknown handle, `409`
    /// while the match is `RUNNING`, `400` for an over-long configuration.
    pub async fn patch_faction(
        &self,
        faction_id: &str,
        requester: Option<&str>,
        patch: DirectivesPatch,
    ) -> Result<FactionConfigViewDto, ApiError> {
        let (id, _) = parse_handle(faction_id)?;
        // Under the control lock: a `start` cannot interleave with the lifecycle check.
        let _control = match self.with_control(id).await {
            Ok((_, control)) => control,
            Err(ApiError::NotFound(_)) => return Err(ApiError::not_found("no such faction")),
            Err(other) => return Err(other),
        };
        let (live, row) = self.seat_row(faction_id).await?;
        let Some(requester) = requester else {
            return Err(ApiError::unauthorized("authentication is required"));
        };
        if row.owner_principal.as_deref() != Some(requester) {
            return Err(ApiError::forbidden(
                "only the seat owner may edit standing directives",
            ));
        }
        let head = self.store().get(live.meta.id).await.map_err(store_error)?;
        // A patch that would change the name says so once the match has started (the name
        // lock never thaws; the directives lock below does, at the conclusion).
        let renames = match &patch.display_name {
            NameChange::Keep => false,
            NameChange::Clear => row.display_name.is_some(),
            NameChange::Set(raw) => Some(raw.as_str()) != row.display_name.as_deref(),
        };
        if renames && has_started(&head) {
            return Err(ApiError::conflict(NAME_LOCKED));
        }
        if directives_locked(&head) {
            return Err(ApiError::conflict(DIRECTIVES_LOCKED));
        }
        // The name first: a refused name must not leave half a patch behind.
        let name_write = match &patch.display_name {
            NameChange::Keep => None,
            NameChange::Clear => Some(None),
            NameChange::Set(raw) => {
                let rows = self
                    .store()
                    .seats(live.meta.id)
                    .await
                    .map_err(store_error)?;
                let reserved = &self.deps().settings.names.reserved_words;
                Some(
                    checked_name(&live.meta, &rows, &row.seat_id, raw, reserved)
                        .map_err(name_error)?,
                )
            }
        }
        .filter(|write| write.as_ref().map(|n| n.name.as_str()) != row.display_name.as_deref());
        if name_write.is_some() && has_started(&head) {
            return Err(ApiError::conflict(NAME_LOCKED));
        }
        let row = match name_write {
            Some(write) => self.write_name(&live, &row.seat_id, write).await?,
            None => row,
        };
        let current = sovereign_config(Some(&row), self.default_tier());
        let keeps_persona = patch.custom_persona.is_none() && patch.persona_preset.is_none();
        let draft = SovereignDraft {
            persona_preset: patch.persona_preset,
            custom_persona: if keeps_persona {
                Some(current.persona().to_owned())
            } else {
                patch.custom_persona
            },
            goals: patch.goals.unwrap_or_else(|| current.goals().to_vec()),
            hard_constraints: patch
                .hard_constraints
                .unwrap_or_else(|| current.hard_constraints().to_vec()),
            model_tier: Some(patch.model_tier.unwrap_or_else(|| current.model_tier())),
        };
        let tier = draft.model_tier.unwrap_or_else(|| current.model_tier());
        let config = SovereignConfig::try_from_draft(draft)
            .map_err(|e| ApiError::bad_request(e.to_string()))?
            .with_model_tier(tier);
        let written = self
            .store()
            .upsert_seat(write_of(&row, &config))
            .await
            .map_err(store_error)?;
        Ok(view(
            &live.meta,
            &written,
            self.default_tier(),
            Some(requester),
        ))
    }

    /// The games `principal` owns a seat in, ascending by game id.
    ///
    /// # Errors
    /// `503` when the store is unavailable.
    pub async fn my_games(&self, principal: &str) -> Result<MyGamesDto, ApiError> {
        let store = self.store();
        let seats = store
            .seats_owned_by(principal, MAX_SEATS_PAGE)
            .await
            .map_err(store_error)?;
        let delay = self.deps().settings.spectator.delay_ticks;
        let mut games = Vec::with_capacity(seats.len());
        let mut head = None;
        for seat in seats {
            if head
                .as_ref()
                .is_none_or(|h: &super::store::GameSummary| h.id != seat.game_id)
            {
                head = match store.get(seat.game_id).await {
                    Ok(found) => Some(found),
                    Err(error) if error.is_not_found() => None,
                    Err(error) => return Err(store_error(error)),
                };
            }
            let Some(game) = head.as_ref().filter(|h| h.id == seat.game_id) else {
                continue;
            };
            let game_id = game.id.to_string();
            let name = seat.display_name.unwrap_or_else(|| {
                // Seat ids are `faction-N`; the default name carries the same number.
                let number = seat
                    .seat_id
                    .strip_prefix("faction-")
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                names::default_name(number)
            });
            games.push(MyGameDto {
                faction_id: handle(&game_id, &seat.seat_id),
                game_id,
                seat_id: seat.seat_id,
                name,
                status: game.status.name(),
                tick: delayed_public_tick(game, delay),
                game_seed: game.seed,
                balance_profile: game.balance_profile.clone(),
                faction_count: game
                    .params
                    .get("factionCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            });
        }
        games.sort_by(|a, b| (&a.game_id, &a.seat_id).cmp(&(&b.game_id, &b.seat_id)));
        Ok(MyGamesDto {
            username: principal.to_owned(),
            games,
        })
    }

    /// The public faction list of a match.
    ///
    /// # Errors
    /// `404` for an unknown match.
    pub async fn factions(&self, game_id: &str) -> Result<Vec<FactionRowDto>, ApiError> {
        let live = self.entry_by_str(game_id).await?;
        let published = live.public();
        let ownership = &self.deps().ownership;
        Ok(live
            .meta
            .seats
            .iter()
            .zip(published.standings.iter())
            .map(|(seat, standing)| FactionRowDto {
                faction_id: seat.faction.as_str().to_owned(),
                name: live.seat_name(seat),
                tint: seat.tint,
                seat_type: seat.seat_type.name(),
                status: if standing.eliminated {
                    "ELIMINATED"
                } else {
                    "ACTIVE"
                },
                score: standing.score,
                rank: standing.rank,
                systems: standing.systems,
                configured: ownership
                    .owner_of(&live.meta.game_id, seat.faction.as_str())
                    .is_some(),
            })
            .collect())
    }

    /// A faction's fog-filtered `WorldView`, for the verified owner of that seat only.
    ///
    /// # Errors
    /// `404` for an unknown match or a requester that is not a seat, `401` without a
    /// principal, `403` when the principal does not own the seat.
    pub async fn world_view(
        &self,
        game_id: &str,
        requester: &str,
        principal: Option<&str>,
    ) -> Result<WorldView, ApiError> {
        let id = parse_game_id(game_id)?;
        let live = self.entry(id).await?;
        let Some(principal) = principal else {
            return Err(ApiError::unauthorized(
                "a faction's view is available only to the authenticated owner of that seat",
            ));
        };
        let Some(seat) = live.meta.seat(requester) else {
            return Err(ApiError::not_found("no such faction in this match"));
        };
        let row = self
            .store()
            .seat(id, requester)
            .await
            .map_err(store_error)?;
        if row.and_then(|r| r.owner_principal).as_deref() != Some(principal) {
            return Err(ApiError::forbidden(
                "a faction's view is available only to the owner of that seat",
            ));
        }
        // The owner's own view is never delayed: it is fogged to what that faction knows.
        let published = live.authoritative();
        let meta = std::sync::Arc::clone(&live.meta);
        let faction = seat.faction.clone();
        blocking(move || {
            WorldViewBuilder::build_with_profile(
                &published.state,
                &meta.scene.adjacency,
                &faction,
                published.inbox.for_recipient(&faction),
                &meta.profile,
            )
        })
        .await?
        .map_err(|_| ApiError::not_found("no such faction in this match"))
    }
}
