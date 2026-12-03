//! Sovereign configuration and seat ownership (`faction_config`).
//!
//! Configuration is never engine state: it feeds prompt assembly and the
//! owner-only views, and is deliberately outside the hashed `GameState`.

use sqlx::postgres::{PgPool, PgRow};
use sqlx::types::Json;
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use crate::db::Database;
use crate::error::{Conflict, Entity, Error, Invalid, Result};
use crate::model::{FactionConfig, FactionConfigUpsert, SeatRef};

/// Largest result of the per-game and per-owner seat listings.
pub const MAX_SEATS_PAGE: u32 = 500;

const SEAT_COLS: &str = "game_id, seat_id, owner_principal, persona, goals, hard_constraints, \
                         model_tier, seat_type, display_name, updated_at";

/// The unique index behind "display names are unique within a game".
const DISPLAY_NAME_INDEX: &str = "faction_config_display_name_uq";

/// Repository of seat configuration and ownership. Cheap to clone.
#[derive(Debug, Clone)]
pub struct FactionConfigRepository {
    pool: PgPool,
}

impl FactionConfigRepository {
    /// A repository on `db`.
    #[must_use]
    pub fn new(db: &Database) -> Self {
        Self {
            pool: db.pool().clone(),
        }
    }

    /// Creates or replaces a seat's configuration. Never changes its owner.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the game does not exist; [`Invalid::Blank`] for a
    /// blank seat id, model tier or seat type.
    #[tracing::instrument(name = "db.seat.upsert", skip_all, fields(game_id = %config.game_id, seat_id = config.seat_id), err(level = "warn"))]
    pub async fn upsert(&self, config: FactionConfigUpsert<'_>) -> Result<FactionConfig> {
        non_blank("seat id", config.seat_id)?;
        non_blank("model tier", config.model_tier)?;
        non_blank("seat type", config.seat_type)?;
        let sql = format!(
            "INSERT INTO faction_config \
                 (game_id, seat_id, persona, goals, hard_constraints, model_tier, seat_type) \
             SELECT $1, $2, $3, $4, $5, $6, $7 WHERE EXISTS (SELECT 1 FROM game WHERE id = $1) \
             ON CONFLICT (game_id, seat_id) DO UPDATE SET \
                 persona = EXCLUDED.persona, goals = EXCLUDED.goals, \
                 hard_constraints = EXCLUDED.hard_constraints, \
                 model_tier = EXCLUDED.model_tier, seat_type = EXCLUDED.seat_type, \
                 updated_at = now() \
             RETURNING {SEAT_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(config.game_id)
            .bind(config.seat_id)
            .bind(config.persona)
            .bind(Json(config.goals))
            .bind(Json(config.hard_constraints))
            .bind(config.model_tier)
            .bind(config.seat_type)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(Error::NotFound(Entity::Game(config.game_id)))?;
        seat_from_row(&row)
    }

    /// Sets (`Some`) or clears (`None`) a seat's display name. `name` is `(name, key)`:
    /// the text as shown and its comparison key; the key is unique within the game.
    /// Never touches the configuration or the owner.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the seat has no configuration row;
    /// [`Conflict::DisplayNameTaken`] if another seat of the game holds the key;
    /// [`Invalid::Blank`] for a blank name or key.
    #[tracing::instrument(name = "db.seat.set_display_name", skip_all, fields(game_id = %game_id, seat_id), err(level = "warn"))]
    pub async fn set_display_name(
        &self,
        game_id: Uuid,
        seat_id: &str,
        name: Option<(&str, &str)>,
    ) -> Result<FactionConfig> {
        if let Some((name, key)) = name {
            non_blank("display name", name)?;
            non_blank("display name key", key)?;
        }
        let sql = format!(
            "UPDATE faction_config \
             SET display_name = $3, display_name_key = $4, updated_at = now() \
             WHERE game_id = $1 AND seat_id = $2 RETURNING {SEAT_COLS}"
        );
        let written = sqlx::query(&sql)
            .bind(game_id)
            .bind(seat_id)
            .bind(name.map(|(name, _)| name))
            .bind(name.map(|(_, key)| key))
            .fetch_optional(&self.pool)
            .await;
        match written {
            Ok(Some(row)) => seat_from_row(&row),
            Ok(None) => Err(seat_not_found(game_id, seat_id)),
            Err(sqlx::Error::Database(db)) if db.constraint() == Some(DISPLAY_NAME_INDEX) => {
                Err(Conflict::DisplayNameTaken { game_id }.into())
            }
            Err(other) => Err(other.into()),
        }
    }

    /// Reads one seat, or `None` if it has no configuration row.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.seat.get", skip_all, fields(game_id = %game_id, seat_id), err)]
    pub async fn get(&self, game_id: Uuid, seat_id: &str) -> Result<Option<FactionConfig>> {
        let sql =
            format!("SELECT {SEAT_COLS} FROM faction_config WHERE game_id = $1 AND seat_id = $2");
        sqlx::query(&sql)
            .bind(game_id)
            .bind(seat_id)
            .fetch_optional(&self.pool)
            .await?
            .as_ref()
            .map(seat_from_row)
            .transpose()
    }

    /// All configured seats of a game, ordered by seat id (at most
    /// [`MAX_SEATS_PAGE`]; a match has a handful).
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.seat.list", skip_all, fields(game_id = %game_id), err)]
    pub async fn list_by_game(&self, game_id: Uuid) -> Result<Vec<FactionConfig>> {
        let sql = format!(
            "SELECT {SEAT_COLS} FROM faction_config WHERE game_id = $1 ORDER BY seat_id LIMIT $2"
        );
        let rows = sqlx::query(&sql)
            .bind(game_id)
            .bind(i64::from(MAX_SEATS_PAGE))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(seat_from_row).collect()
    }

    /// Binds `principal` as the seat's owner. Idempotent for the same
    /// principal; never steals a seat.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the seat has no configuration row;
    /// [`Conflict::SeatOwned`] if another principal owns it;
    /// [`Invalid::Blank`] for a blank principal.
    #[tracing::instrument(name = "db.seat.bind_owner", skip_all, fields(game_id = %game_id, seat_id), err(level = "warn"))]
    pub async fn bind_owner(
        &self,
        game_id: Uuid,
        seat_id: &str,
        principal: &str,
    ) -> Result<FactionConfig> {
        non_blank("owner principal", principal)?;
        let sql = format!(
            "UPDATE faction_config SET owner_principal = $3, updated_at = now() \
             WHERE game_id = $1 AND seat_id = $2 \
               AND (owner_principal IS NULL OR owner_principal = $3) \
             RETURNING {SEAT_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(game_id)
            .bind(seat_id)
            .bind(principal)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(row) => seat_from_row(&row),
            // Nothing matched: either the seat is missing or someone else has it.
            None => match self.get(game_id, seat_id).await? {
                Some(_) => Err(Conflict::SeatOwned {
                    game_id,
                    seat_id: seat_id.to_owned(),
                }
                .into()),
                None => Err(seat_not_found(game_id, seat_id)),
            },
        }
    }

    /// Clears the seat's owner (idempotent).
    ///
    /// # Errors
    /// [`Error::NotFound`] if the seat has no configuration row.
    #[tracing::instrument(name = "db.seat.unbind_owner", skip_all, fields(game_id = %game_id, seat_id), err(level = "warn"))]
    pub async fn unbind_owner(&self, game_id: Uuid, seat_id: &str) -> Result<FactionConfig> {
        let sql = format!(
            "UPDATE faction_config SET owner_principal = NULL, updated_at = now() \
             WHERE game_id = $1 AND seat_id = $2 RETURNING {SEAT_COLS}"
        );
        let row = sqlx::query(&sql)
            .bind(game_id)
            .bind(seat_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| seat_not_found(game_id, seat_id))?;
        seat_from_row(&row)
    }

    /// The "attach" primitive: returns the seat `principal` already owns in
    /// this game, else atomically claims the first unowned seat (by seat id,
    /// optionally only seats of `seat_type`). `None` when no seat is free.
    /// Concurrent claimers never receive the same seat.
    ///
    /// # Errors
    /// [`Error::NotFound`] if the game does not exist; [`Invalid::Blank`] for a
    /// blank principal.
    #[tracing::instrument(name = "db.seat.claim", skip_all, fields(game_id = %game_id), err(level = "warn"))]
    pub async fn claim_free_seat(
        &self,
        game_id: Uuid,
        principal: &str,
        seat_type: Option<&str>,
    ) -> Result<Option<FactionConfig>> {
        non_blank("owner principal", principal)?;
        let mut tx = self.pool.begin().await?;
        // Serialise claims per game on the game row (a shared lock would let two
        // claimers of the same principal each take a different free seat).
        lock_game_for_claim(&mut tx, game_id).await?;

        let sql = format!(
            "SELECT {SEAT_COLS} FROM faction_config \
             WHERE game_id = $1 AND owner_principal = $2 ORDER BY seat_id LIMIT 1"
        );
        if let Some(row) = sqlx::query(&sql)
            .bind(game_id)
            .bind(principal)
            .fetch_optional(&mut *tx)
            .await?
        {
            return seat_from_row(&row).map(Some);
        }

        let sql = format!(
            "UPDATE faction_config SET owner_principal = $2, updated_at = now() \
             WHERE game_id = $1 AND seat_id = ( \
                 SELECT seat_id FROM faction_config \
                 WHERE game_id = $1 AND owner_principal IS NULL \
                   AND ($3::text IS NULL OR seat_type = $3) \
                 ORDER BY length(seat_id), seat_id LIMIT 1) \
             RETURNING {SEAT_COLS}"
        );
        let claimed = sqlx::query(&sql)
            .bind(game_id)
            .bind(principal)
            .bind(seat_type)
            .fetch_optional(&mut *tx)
            .await?
            .as_ref()
            .map(seat_from_row)
            .transpose()?;
        tx.commit().await?;
        Ok(claimed)
    }

    /// The seats `principal` owns, across games (at most `limit`, clamped to
    /// `1..=`[`MAX_SEATS_PAGE`]), ordered by `(game_id, seat_id)`.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.seat.owned_by", skip_all, err)]
    pub async fn seats_owned_by(&self, principal: &str, limit: u32) -> Result<Vec<SeatRef>> {
        let limit = if limit == 0 {
            MAX_SEATS_PAGE
        } else {
            limit.min(MAX_SEATS_PAGE)
        };
        let rows = sqlx::query(
            "SELECT game_id, seat_id, display_name FROM faction_config WHERE owner_principal = $1 \
             ORDER BY game_id, seat_id LIMIT $2",
        )
        .bind(principal)
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(SeatRef {
                    game_id: row.try_get("game_id")?,
                    seat_id: row.try_get("seat_id")?,
                    display_name: row.try_get("display_name")?,
                })
            })
            .collect()
    }

    /// Whether `principal` owns the seat — the gate of every owner-only view.
    /// Default deny: a missing seat or an unowned seat is `false`.
    ///
    /// # Errors
    /// [`Error::Database`] on failure.
    #[tracing::instrument(name = "db.seat.is_owner", skip_all, fields(game_id = %game_id, seat_id), err)]
    pub async fn is_owner(&self, game_id: Uuid, seat_id: &str, principal: &str) -> Result<bool> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM faction_config \
             WHERE game_id = $1 AND seat_id = $2 AND owner_principal = $3)",
        )
        .bind(game_id)
        .bind(seat_id)
        .bind(principal)
        .fetch_one(&self.pool)
        .await?)
    }
}

async fn lock_game_for_claim(tx: &mut Transaction<'_, Postgres>, game_id: Uuid) -> Result<()> {
    sqlx::query("SELECT 1 FROM game WHERE id = $1 FOR NO KEY UPDATE")
        .bind(game_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(|_| ())
        .ok_or(Error::NotFound(Entity::Game(game_id)))
}

fn seat_not_found(game_id: Uuid, seat_id: &str) -> Error {
    Error::NotFound(Entity::Seat {
        game_id,
        seat_id: seat_id.to_owned(),
    })
}

fn non_blank(what: &'static str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(Invalid::Blank(what).into());
    }
    Ok(())
}

fn seat_from_row(row: &PgRow) -> Result<FactionConfig> {
    Ok(FactionConfig {
        game_id: row.try_get("game_id")?,
        seat_id: row.try_get("seat_id")?,
        owner_principal: row.try_get("owner_principal")?,
        persona: row.try_get("persona")?,
        goals: row.try_get("goals")?,
        hard_constraints: row.try_get("hard_constraints")?,
        model_tier: row.try_get("model_tier")?,
        seat_type: row.try_get("seat_type")?,
        display_name: row.try_get("display_name")?,
        updated_at: row.try_get("updated_at")?,
    })
}
