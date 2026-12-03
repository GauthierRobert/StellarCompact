//! REST handlers of the match service (`docs/specs/rest-api.md`), relative to `/api`.
//!
//! Handlers are thin: they authenticate, validate input into typed requests, call the
//! [`MatchService`](super::MatchService) and shape the response. Reads are served from the
//! published snapshot of a match — never from its actor.

use std::time::Duration;

use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, Request, State},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use http::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use stellar_agent::prompt::SovereignDraft;
use stellar_engine::state::GameStatus;

use super::{
    factions::{DirectivesPatch, NameChange},
    model::{BboxDto, EventDto, EventsPageDto},
    service::{Caller, CreateMatch, parse_game_id, store_error},
    store::MAX_EVENTS_PAGE,
};
use crate::{
    app::AppState,
    auth::{MaybePrincipal, Principal, RequirePrincipal},
    error::ApiError,
    extract::{ApiJson, ApiPath, ApiQuery},
    net::ClientIp,
};

/// Largest `POST /api/games` body.
const CREATE_BODY_LIMIT: usize = 16 * 1024;
/// Largest Sovereign configuration body.
const FACTION_BODY_LIMIT: usize = 64 * 1024;
/// Events returned when `limit` is absent.
const DEFAULT_EVENTS_LIMIT: i64 = 200;
/// Matches returned by `GET /api/games` when `limit` is absent.
const DEFAULT_GAMES_LIMIT: i64 = 50;
/// Most matches `GET /api/games` returns.
const MAX_GAMES_LIMIT: i64 = 200;

/// The match routes.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/games",
            post(create)
                .layer(DefaultBodyLimit::max(CREATE_BODY_LIMIT))
                .get(list),
        )
        .route("/games/{gameId}", get(summary))
        .route("/games/{gameId}/start", post(start))
        .route("/games/{gameId}/pause", post(pause))
        .route("/games/{gameId}/resume", post(resume))
        .route("/games/{gameId}/access", get(access))
        .route("/games/{gameId}/state", get(state_view))
        .route("/games/{gameId}/events", get(events))
        .route("/games/{gameId}/leaderboard", get(leaderboard))
        .route("/games/{gameId}/replay", get(replay_manifest))
        .route("/games/{gameId}/replay/{tick}", get(replay_frame))
        .route(
            "/games/{gameId}/factions",
            get(factions)
                .post(attach)
                .layer(DefaultBodyLimit::max(FACTION_BODY_LIMIT)),
        )
        .route(
            "/factions/{factionId}",
            get(faction_view)
                .patch(patch_faction)
                .layer(DefaultBodyLimit::max(FACTION_BODY_LIMIT)),
        )
        .route("/me/games", get(my_games))
        // `{gameSeed}` only because the tile routes already name this segment so; here it
        // carries the game id.
        .route("/galaxy/{gameSeed}/overlay", get(overlay))
        .route("/system/llm", get(super::llm::status))
}

/// The raw request body; a body over the route's limit is a problem+json `413`.
struct RawBody(Bytes);

impl<S: Send + Sync> FromRequest<S> for RawBody {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Bytes::from_request(request, state).await {
            Ok(bytes) => Ok(Self(bytes)),
            Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                Err(ApiError::PayloadTooLarge(
                    "the request body exceeds the limit of this endpoint".to_owned(),
                ))
            }
            Err(_) => Err(ApiError::bad_request("the request body could not be read")),
        }
    }
}

/// An optional JSON object body: an absent or empty body means "all defaults".
fn optional_json<T: serde::de::DeserializeOwned + Default>(body: &Bytes) -> Result<T, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(body).map_err(|_| {
        ApiError::bad_request("the request body is not a valid JSON object for this endpoint")
    })
}

/// Longest `joinCode` looked at (a real one is 16 characters).
const MAX_JOIN_CODE_BYTES: usize = 64;

fn invalid_body() -> ApiError {
    ApiError::bad_request("the request body is not a valid JSON object for this endpoint")
}

/// Applies `auth.require_login_for_writes`.
fn writer(state: &AppState, principal: Option<Principal>) -> Result<Option<String>, ApiError> {
    match principal {
        Some(principal) => Ok(Some(principal.name)),
        None if state.settings.auth.require_login_for_writes => {
            Err(ApiError::unauthorized("authentication is required"))
        }
        None => Ok(None),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct CreateBody {
    seed: Option<Value>,
    size: Option<String>,
    galaxy_shape: Option<String>,
    faction_count: Option<i64>,
    tick_interval_ms: Option<i64>,
    victory_condition: Option<String>,
    balance_profile: Option<String>,
    seats: Option<Vec<String>>,
    join_policy: Option<String>,
}

/// `POST /api/games`
async fn create(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    client: ClientIp,
    RawBody(body): RawBody,
) -> Result<Response, ApiError> {
    let created_by = writer(&state, principal)?;
    // An anonymous creator is limited by its *resolved* client address (the TCP peer, or the
    // forwarded address when the peer is a trusted proxy) — never by a header it controls.
    let key = match (&created_by, client.key()) {
        (Some(name), _) => format!("user:{name}"),
        (None, Some(addr)) => format!("addr:{addr}"),
        (None, None) => "anonymous".to_owned(),
    };
    state.matches.check_create_rate(&key)?;
    let body: CreateBody = optional_json(&body)?;
    let seed =
        match body.seed {
            None | Some(Value::Null) => None,
            // An integer only: a float or a string would silently lose or change the seed.
            Some(value) => Some(value.as_i64().ok_or_else(|| {
                ApiError::bad_request("seed must be an integer within ±(2^53 − 1)")
            })?),
        };
    let summary = state
        .matches
        .create(CreateMatch {
            seed,
            faction_count: body.faction_count,
            balance_profile: body.balance_profile,
            size: body.size,
            galaxy_shape: body.galaxy_shape,
            tick_interval_ms: body.tick_interval_ms,
            victory_condition: body.victory_condition,
            seats: body.seats.unwrap_or_default(),
            created_by,
            demo: false,
            join_policy: body.join_policy,
        })
        .await?;
    Ok((StatusCode::CREATED, ApiJson(summary)).into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListQuery {
    status: Option<String>,
    limit: Option<i64>,
}

/// `GET /api/games?status=&limit=` — newest first.
async fn list(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiQuery(query): ApiQuery<ListQuery>,
) -> Result<Response, ApiError> {
    let status = match query
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(name) => Some(
            GameStatus::from_name(&name.to_ascii_uppercase())
                .ok_or_else(|| ApiError::bad_request("unknown status"))?,
        ),
        None => None,
    };
    let limit = query
        .limit
        .unwrap_or(DEFAULT_GAMES_LIMIT)
        .clamp(1, MAX_GAMES_LIMIT);
    let games = state
        .matches
        .list(
            status,
            u32::try_from(limit).unwrap_or(1),
            principal.as_ref().map(|p| p.name.as_str()),
        )
        .await?;
    Ok(ApiJson(games).into_response())
}

/// `GET /api/games/{gameId}`
async fn summary(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let live = state.matches.entry_by_str(&game_id).await?;
    let principal = principal.as_ref().map(|p| p.name.as_str());
    Ok(ApiJson(state.matches.summary_for(&live, principal)).into_response())
}

/// `GET /api/games/{gameId}/access` — what the caller may do with the match.
async fn access(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let principal = principal.as_ref().map(|p| p.name.as_str());
    Ok(ApiJson(state.matches.access(&game_id, principal).await?).into_response())
}

/// `POST /api/games/{gameId}/start`
async fn start(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&game_id)?;
    let caller = Caller::Request(principal.map(|p| p.name));
    Ok(ApiJson(state.matches.start(id, caller).await?).into_response())
}

/// `POST /api/games/{gameId}/pause`
async fn pause(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&game_id)?;
    let caller = Caller::Request(principal.map(|p| p.name));
    Ok(ApiJson(state.matches.pause(id, caller).await?).into_response())
}

/// `POST /api/games/{gameId}/resume`
async fn resume(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&game_id)?;
    let caller = Caller::Request(principal.map(|p| p.name));
    Ok(ApiJson(state.matches.resume(id, caller).await?).into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StateQuery {
    requester: Option<String>,
}

/// `GET /api/games/{gameId}/state[?requester=factionId]`
///
/// Without `requester`: the strictly public `SpectatorView`. With it: that faction's
/// fog-filtered `WorldView`, for the verified owner of the seat only.
async fn state_view(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
    ApiQuery(query): ApiQuery<StateQuery>,
) -> Result<Response, ApiError> {
    match query.requester.as_deref().filter(|r| !r.is_empty()) {
        None => {
            let live = state.matches.entry_by_str(&game_id).await?;
            let view = live
                .public()
                .spectator(&live.meta, |seat| live.seat_name(seat));
            Ok(ApiJson(view).into_response())
        }
        Some(requester) => {
            let principal = principal.as_ref().map(|p| p.name.as_str());
            let view = state
                .matches
                .world_view(&game_id, requester, principal)
                .await?;
            Ok(ApiJson(view).into_response())
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct EventsQuery {
    from_tick: Option<i64>,
    limit: Option<i64>,
}

/// `GET /api/games/{gameId}/events?fromTick=&limit=`
async fn events(
    State(state): State<AppState>,
    ApiPath(game_id): ApiPath<String>,
    ApiQuery(query): ApiQuery<EventsQuery>,
) -> Result<Response, ApiError> {
    let live = state.matches.entry_by_str(&game_id).await?;
    let from_tick = query.from_tick.unwrap_or(0).max(0);
    // Clamped, never rejected: a client asking for too many simply gets the maximum.
    let limit = query
        .limit
        .unwrap_or(DEFAULT_EVENTS_LIMIT)
        .clamp(1, i64::from(MAX_EVENTS_PAGE));
    // The log is read from the store, which is ahead of what is public by the tick being
    // committed and by the spectator delay: nothing past the public head leaves here.
    let Some(visible) = live.public().last_resolved_tick else {
        return Ok(ApiJson(EventsPageDto {
            game_id: live.meta.game_id.clone(),
            from_tick,
            events: Vec::new(),
            next_from_tick: -1,
        })
        .into_response());
    };
    let page = state
        .matches
        .store()
        .events_page(live.meta.id, from_tick, u32::try_from(limit).unwrap_or(1))
        .await
        .map_err(store_error)?;
    let next_from_tick = if page.next_from_tick > visible {
        -1
    } else {
        page.next_from_tick
    };
    Ok(ApiJson(EventsPageDto {
        game_id: live.meta.game_id.clone(),
        from_tick,
        events: page
            .events
            .into_iter()
            .filter(|event| event.tick <= visible)
            .map(EventDto::from_stored)
            .collect(),
        next_from_tick,
    })
    .into_response())
}

/// `GET /api/games/{gameId}/leaderboard`
async fn leaderboard(
    State(state): State<AppState>,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let live = state.matches.entry_by_str(&game_id).await?;
    Ok(ApiJson(live.public().leaderboard(&live.meta)).into_response())
}

/// `GET /api/games/{gameId}/replay`
async fn replay_manifest(
    State(state): State<AppState>,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&game_id)?;
    Ok(ApiJson(state.matches.replay_manifest(id).await?).into_response())
}

/// `GET /api/games/{gameId}/replay/{tick}`
async fn replay_frame(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    client: ClientIp,
    ApiPath((game_id, tick)): ApiPath<(String, i64)>,
) -> Result<Response, ApiError> {
    let id = parse_game_id(&game_id)?;
    // Fairness key: the principal when there is one, else the resolved client address.
    let client = match (principal, client.key()) {
        (Some(principal), _) => format!("user:{}", principal.name),
        (None, Some(ip)) => format!("ip:{ip}"),
        (None, None) => "anonymous".to_owned(),
    };
    match state.matches.replay_frame(id, tick, &client).await {
        Ok(frame) => Ok(ApiJson(&*frame).into_response()),
        Err(error @ ApiError::TooManyRequests(_)) => Ok(crate::http::with_retry_after(
            error.into_response(),
            Duration::from_secs(1),
        )),
        Err(error) => Err(error),
    }
}

/// `GET /api/games/{gameId}/factions`
async fn factions(
    State(state): State<AppState>,
    ApiPath(game_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    Ok(ApiJson(state.matches.factions(&game_id).await?).into_response())
}

/// `POST /api/games/{gameId}/factions`
async fn attach(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(game_id): ApiPath<String>,
    RawBody(body): RawBody,
) -> Result<Response, ApiError> {
    // Resolve the match first so an unknown one is 404 for everyone.
    state.matches.entry_by_str(&game_id).await?;
    let Some(principal) = principal else {
        return Err(ApiError::unauthorized(
            "an authenticated principal is required to attach a Sovereign configuration",
        ));
    };
    // `joinCode` rides in the same object as the configuration but is not part of it.
    let mut body: Value = if body.iter().all(u8::is_ascii_whitespace) {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_slice(&body).map_err(|_| invalid_body())?
    };
    let join_code = match body
        .as_object_mut()
        .ok_or_else(invalid_body)?
        .remove("joinCode")
    {
        None | Some(Value::Null) => None,
        Some(Value::String(code)) if code.len() <= MAX_JOIN_CODE_BYTES => Some(code),
        Some(_) => return Err(ApiError::bad_request("joinCode must be a short string")),
    };
    // So does `displayName`: it names the seat, it is not part of what the model is told.
    let display_name = match body
        .as_object_mut()
        .ok_or_else(invalid_body)?
        .remove("displayName")
    {
        None => NameChange::Keep,
        Some(Value::Null) => NameChange::Clear,
        Some(Value::String(name)) => NameChange::Set(name),
        Some(_) => {
            return Err(ApiError::bad_request(
                "displayName: must be a string or null",
            ));
        }
    };
    let draft: SovereignDraft = serde_json::from_value(body).map_err(|_| invalid_body())?;
    let attached = state
        .matches
        .attach(
            &game_id,
            &principal.name,
            draft,
            join_code.as_deref(),
            display_name,
        )
        .await?;
    Ok((StatusCode::CREATED, ApiJson(attached)).into_response())
}

/// `GET /api/factions/{factionId}`
async fn faction_view(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(faction_id): ApiPath<String>,
) -> Result<Response, ApiError> {
    let requester = principal.as_ref().map(|p| p.name.as_str());
    Ok(ApiJson(state.matches.faction_view(&faction_id, requester).await?).into_response())
}

/// `PATCH /api/factions/{factionId}`
async fn patch_faction(
    State(state): State<AppState>,
    MaybePrincipal(principal): MaybePrincipal,
    ApiPath(faction_id): ApiPath<String>,
    RawBody(body): RawBody,
) -> Result<Response, ApiError> {
    let requester = principal.as_ref().map(|p| p.name.as_str());
    // Authorisation is decided before the body is even parsed.
    let patch: Result<DirectivesPatch, ApiError> = optional_json(&body);
    let view = match patch {
        Ok(patch) => {
            state
                .matches
                .patch_faction(&faction_id, requester, patch)
                .await?
        }
        Err(bad_body) => state
            .matches
            .patch_faction(&faction_id, requester, DirectivesPatch::default())
            .await
            .and(Err(bad_body))?,
    };
    Ok(ApiJson(view).into_response())
}

/// `GET /api/me/games`
async fn my_games(
    State(state): State<AppState>,
    RequirePrincipal(principal): RequirePrincipal,
) -> Result<Response, ApiError> {
    Ok(ApiJson(state.matches.my_games(&principal.name).await?).into_response())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct OverlayQuery {
    bbox: Option<String>,
    min_x: Option<f64>,
    min_y: Option<f64>,
    max_x: Option<f64>,
    max_y: Option<f64>,
    since_tick: Option<i64>,
}

fn parse_bbox(query: &OverlayQuery) -> Result<BboxDto, ApiError> {
    let bad = || {
        ApiError::bad_request(
            "bbox is required: bbox=minX,minY,maxX,maxY (or minX, minY, maxX and maxY), finite numbers",
        )
    };
    let corners: [f64; 4] = match &query.bbox {
        Some(bbox) => {
            let parts: Vec<f64> = bbox
                .split(',')
                .map(|part| part.trim().parse::<f64>())
                .collect::<Result<_, _>>()
                .map_err(|_| bad())?;
            <[f64; 4]>::try_from(parts).map_err(|_| bad())?
        }
        None => match (query.min_x, query.min_y, query.max_x, query.max_y) {
            (Some(a), Some(b), Some(c), Some(d)) => [a, b, c, d],
            _ => return Err(bad()),
        },
    };
    if !corners.iter().all(|v| v.is_finite()) {
        return Err(bad());
    }
    let [x1, y1, x2, y2] = corners;
    Ok(BboxDto {
        min_x: x1.min(x2),
        min_y: y1.min(y2),
        max_x: x1.max(x2),
        max_y: y1.max(y2),
    })
}

/// `GET /api/galaxy/{gameId}/overlay?bbox=minX,minY,maxX,maxY&sinceTick=N`
async fn overlay(
    State(state): State<AppState>,
    ApiPath(game_id): ApiPath<String>,
    ApiQuery(query): ApiQuery<OverlayQuery>,
) -> Result<Response, ApiError> {
    let bbox = parse_bbox(&query)?;
    let live = state.matches.entry_by_str(&game_id).await?;
    let published = live.public();
    let body = published
        .overlay
        .query(&live.meta.game_id, bbox, query.since_tick.unwrap_or(0));
    Ok(ApiJson(body).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(bbox: Option<&str>) -> OverlayQuery {
        OverlayQuery {
            bbox: bbox.map(str::to_owned),
            ..OverlayQuery::default()
        }
    }

    #[test]
    fn bbox_accepts_both_forms_and_normalises_corners() {
        let comma = parse_bbox(&query(Some("10, -5,-10,5"))).expect("parses");
        assert_eq!(
            (comma.min_x, comma.min_y, comma.max_x, comma.max_y),
            (-10.0, -5.0, 10.0, 5.0)
        );
        let separate = parse_bbox(&OverlayQuery {
            min_x: Some(-1000.0),
            min_y: Some(-1000.0),
            max_x: Some(1000.0),
            max_y: Some(1000.0),
            ..OverlayQuery::default()
        })
        .expect("parses");
        assert!(separate.contains(0.0, 999.5));
    }

    #[test]
    fn bbox_rejects_missing_short_and_non_finite_input() {
        for bad in [
            None,
            Some(""),
            Some("1,2,3"),
            Some("1,2,3,4,5"),
            Some("a,b,c,d"),
            Some("1,2,3,NaN"),
            Some("1,2,inf,4"),
        ] {
            assert!(parse_bbox(&query(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_empty_body_means_defaults() {
        let body: CreateBody = optional_json(&Bytes::from_static(b"  \n")).expect("defaults");
        assert!(body.seed.is_none() && body.seats.is_none());
        assert!(optional_json::<CreateBody>(&Bytes::from_static(b"[1,2]")).is_err());
        assert!(optional_json::<CreateBody>(&Bytes::from_static(b"{not json")).is_err());
    }
}
