//! Shared harness for the PostgreSQL integration tests.
//!
//! Every test gets its own freshly migrated schema in the database named by
//! `STELLAR_TEST_DATABASE_URL` (or `DATABASE_URL`), so tests run in parallel
//! without seeing each other. With neither variable set the tests report that
//! they were skipped and pass.

#![allow(dead_code)]

use std::time::Duration;

use serde_json::{Value, json};
use sqlx::Connection;
use sqlx::postgres::PgConnection;
use stellar_engine::state::{GameState, GameStatus};
use stellar_engine::testkit::samples;
use stellar_persistence::{
    CommitOutcome, Database, DatabaseConfig, EventRecord, FactionConfigRepository, GameRepository,
    GameSummary, NewGame, Result, StateSnapshot, TickCommit,
};
use uuid::Uuid;

/// The environment variables consulted for the test database, in order.
pub const URL_VARS: [&str; 2] = ["STELLAR_TEST_DATABASE_URL", "DATABASE_URL"];

pub fn database_url() -> Option<String> {
    URL_VARS
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|url| !url.trim().is_empty()))
}

/// An isolated, migrated schema plus repositories on it.
pub struct TestDb {
    pub db: Database,
    pub games: GameRepository,
    pub seats: FactionConfigRepository,
    pub schema: String,
    url: String,
}

impl TestDb {
    /// `None` (after printing why) when no test database is configured.
    pub async fn try_new() -> Option<Self> {
        let Some(url) = database_url() else {
            eprintln!(
                "SKIPPED: set STELLAR_TEST_DATABASE_URL (or DATABASE_URL) to a PostgreSQL \
                 database to run the persistence integration tests"
            );
            return None;
        };
        let schema = format!("t_{}", Uuid::new_v4().simple());
        let mut admin = PgConnection::connect(&url)
            .await
            .expect("connect to the test database");
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&mut admin)
            .await
            .expect("create the test schema");
        admin.close().await.expect("close admin connection");

        let db = Self::connect(&url, &schema, 8).await;
        db.migrate().await.expect("migrate the test schema");
        Some(Self {
            games: GameRepository::new(&db),
            seats: FactionConfigRepository::new(&db),
            db,
            schema,
            url,
        })
    }

    async fn connect(url: &str, schema: &str, max_connections: u32) -> Database {
        let mut config = DatabaseConfig::new(url, max_connections);
        config.schema = Some(schema.to_owned());
        config.acquire_timeout = Duration::from_secs(30);
        config.application_name = "stellar-persistence-tests".to_owned();
        Database::connect_with(config)
            .await
            .expect("connect to the test schema")
    }

    /// A second, independent pool on the same schema.
    pub async fn another_pool(&self) -> Database {
        Self::connect(&self.url, &self.schema, 2).await
    }

    /// Runs raw SQL (possibly several statements) in the test schema.
    pub async fn sql(&self, sql: &str) -> std::result::Result<u64, sqlx::Error> {
        sqlx::raw_sql(sql)
            .execute(self.db.pool())
            .await
            .map(|done| done.rows_affected())
    }

    pub async fn count(&self, table: &str) -> i64 {
        sqlx::query_scalar(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(self.db.pool())
            .await
            .expect("count rows")
    }

    /// Drops the schema. Call at the end of a test (a failed test leaves its
    /// schema behind for inspection).
    pub async fn finish(self) {
        self.db.close().await;
        let mut admin = PgConnection::connect(&self.url)
            .await
            .expect("connect to the test database");
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
            .execute(&mut admin)
            .await
            .expect("drop the test schema");
        admin.close().await.expect("close admin connection");
    }

    /// Creates a game from `state` and returns its summary.
    pub async fn create_game(&self, state: &GameState) -> GameSummary {
        let initial = StateSnapshot::encode(state).expect("encode");
        self.games
            .create(NewGame {
                id: Uuid::new_v4(),
                initial: &initial,
                params: &json!({ "factionCount": 2, "seats": ["SCRIPTED", "LLM"] }),
            })
            .await
            .expect("create game")
    }

    /// A `RUNNING` game created from the engine's sample state (tick 7).
    pub async fn running_game(&self) -> (GameSummary, GameState) {
        let state = samples::game_state();
        assert_eq!(state.status, GameStatus::Running);
        (self.create_game(&state).await, state)
    }

    /// Commits `tick` with a state derived from `base`, `events` public events
    /// and a small action batch.
    pub async fn commit(
        &self,
        games: &GameRepository,
        game_id: Uuid,
        base: &GameState,
        tick: i64,
        events: usize,
    ) -> Result<CommitOutcome> {
        let state = state_at(base, tick);
        let snapshot = StateSnapshot::encode(&state).expect("encode");
        games
            .commit_tick(TickCommit {
                game_id,
                tick,
                state: &snapshot,
                status: GameStatus::Running,
                expected_version: None,
                actions: &actions_for(tick),
                messages: &json!([{ "from": "faction-A", "to": "faction-B", "text": format!("tick {tick}") }]),
                events: &events_for(tick, events),
            })
            .await
    }
}

/// A distinct, valid state for `tick`: the base advanced to the tick with a
/// stockpile that depends on it (so every tick hashes differently).
pub fn state_at(base: &GameState, tick: i64) -> GameState {
    let mut state = base.clone().with_tick(tick);
    for faction in state.factions.values_mut() {
        faction.stockpiles.energy += tick as f64 * 0.1;
        faction.reputation -= tick as f64 / 3.0;
    }
    state
}

pub fn actions_for(tick: i64) -> Value {
    json!({
        "faction-A": [{ "type": "HOLD" }],
        "faction-B": [{ "type": "PLACE_ORDER", "price": 3.25 + tick as f64 * 0.1, "quantity": -0.0 }],
    })
}

pub fn events_for(tick: i64, count: usize) -> Vec<EventRecord> {
    (0..count)
        .map(|seq| EventRecord {
            seq: i32::try_from(seq).expect("seq"),
            event_type: if seq % 2 == 0 {
                "FLEET_ARRIVED"
            } else {
                "TREATY_SIGNED"
            }
            .to_owned(),
            payload: json!({
                "type": if seq % 2 == 0 { "FLEET_ARRIVED" } else { "TREATY_SIGNED" },
                "parties": ["faction-A"],
                "tick": tick,
                "seq": seq,
            }),
        })
        .collect()
}
