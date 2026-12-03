//! Harness of the match-service tests: stores (memory / an isolated Postgres schema), a
//! router-level client and helpers that drive a match.

#![allow(dead_code)]

use std::{sync::Arc, time::Duration};

use axum::{Router, body::Body};
use http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use serde_json::Value;
use stellar_persistence::{Database, DatabaseConfig};
use stellar_server::{
    AppState, Settings,
    http::build_router,
    matches::{MatchStore, MemoryStore, PostgresStore},
};
use tower::ServiceExt;
use uuid::Uuid;

use super::test_settings;

/// Generous bound for "the match reaches …" waits.
pub const LONG_WAIT: Duration = Duration::from_secs(60);

/// Test settings with a fast tick loop.
pub fn fast_settings() -> Settings {
    let mut settings = test_settings();
    settings.matches.min_tick_interval = Duration::from_millis(1);
    settings.matches.create_per_minute = 100_000;
    settings.matches.max_running = 256;
    // Tests create many matches as one user; the quota tests lower these again.
    settings.matches.max_running_per_principal = 256;
    settings.matches.max_unfinished_per_principal = 10_000;
    settings.matches.max_llm_seats_per_principal = 10_000;
    settings.tick.negotiation_timeout = Duration::from_millis(500);
    settings.tick.action_timeout = Duration::from_millis(500);
    settings
}

pub fn database_url() -> Option<String> {
    std::env::var("STELLAR_TEST_DATABASE_URL")
        .ok()
        .filter(|url| !url.trim().is_empty())
}

/// An isolated, migrated schema of the test database. The schema is dropped when the last
/// clone goes away, so keep one alive for as long as anything uses the schema (`App` does).
#[derive(Debug, Clone)]
pub struct TestSchema {
    pub url: String,
    pub schema: String,
    _guard: Arc<SchemaGuard>,
}

/// Drops the schema on teardown. A panicking (failed) test leaves its schema behind for
/// inspection, as the persistence tests do.
#[derive(Debug)]
struct SchemaGuard {
    url: String,
    schema: String,
}

impl Drop for SchemaGuard {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let (url, schema) = (self.url.clone(), self.schema.clone());
        // Its own thread and runtime: `drop` is synchronous and usually runs on a worker of
        // the test's runtime. Pools still open on the schema are fine — the drop waits (at
        // most `lock_timeout`) for a transaction in flight.
        let worker = std::thread::spawn(move || -> Result<(), String> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime.block_on(async {
                use sqlx::Connection as _;
                let mut admin = sqlx::PgConnection::connect(&url)
                    .await
                    .map_err(|e| e.to_string())?;
                sqlx::query("SET lock_timeout = '15s'")
                    .execute(&mut admin)
                    .await
                    .map_err(|e| e.to_string())?;
                sqlx::query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
                    .execute(&mut admin)
                    .await
                    .map_err(|e| e.to_string())?;
                admin.close().await.map_err(|e| e.to_string())
            })
        });
        match worker.join() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("could not drop test schema {}: {error}", self.schema),
            Err(_) => eprintln!("could not drop test schema {}", self.schema),
        }
    }
}

impl TestSchema {
    /// `None` (after printing why) when no test database is configured.
    pub async fn create() -> Option<Self> {
        let Some(url) = database_url() else {
            eprintln!("SKIPPED: set STELLAR_TEST_DATABASE_URL to run the Postgres variant");
            return None;
        };
        let schema = format!("s_{}", Uuid::new_v4().simple());
        let admin = Database::connect(&url, 1).await.expect("connect");
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(admin.pool())
            .await
            .expect("create the test schema");
        admin.close().await;
        let guard = Arc::new(SchemaGuard {
            url: url.clone(),
            schema: schema.clone(),
        });
        Some(Self {
            url,
            schema,
            _guard: guard,
        })
    }

    /// A fresh pool on the schema (migrated on first use).
    pub async fn database(&self, max_connections: u32) -> Database {
        let mut config = DatabaseConfig::new(self.url.clone(), max_connections);
        config.schema = Some(self.schema.clone());
        config.acquire_timeout = Duration::from_secs(30);
        let db = Database::connect_with(config).await.expect("connect");
        db.migrate().await.expect("migrate");
        db
    }

    pub async fn store(&self, settings: &Settings) -> Arc<PostgresStore> {
        Arc::new(PostgresStore::new(
            self.database(8).await,
            settings.matches.keyframe_interval,
        ))
    }
}

pub fn memory_store(settings: &Settings) -> Arc<dyn MatchStore> {
    Arc::new(MemoryStore::new(
        settings.matches.memory_store_max_games,
        settings.matches.keyframe_interval,
    ))
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "body is not JSON ({e}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    /// Asserts a 2xx JSON answer with `status` and returns the body.
    pub fn ok(&self, status: StatusCode) -> Value {
        assert_eq!(
            self.status,
            status,
            "{:?}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(self.header("cache-control"), Some("no-store"));
        self.json()
    }

    /// Asserts an RFC 9457 problem document with `status`; returns its `detail`.
    pub fn problem(&self, status: StatusCode) -> String {
        assert_eq!(
            self.status,
            status,
            "{:?}",
            String::from_utf8_lossy(&self.body)
        );
        assert_eq!(
            self.header("content-type"),
            Some("application/problem+json")
        );
        let body = self.json();
        assert_eq!(body["status"], status.as_u16());
        body["detail"].as_str().unwrap_or_default().to_owned()
    }
}

/// A router-level client over one `AppState`.
#[derive(Clone)]
pub struct App {
    pub router: Router,
    pub state: AppState,
    /// Keeps the Postgres schema the app runs on alive (dropped with the last clone).
    _schema: Option<TestSchema>,
}

impl App {
    pub fn new(state: AppState) -> Self {
        Self {
            router: build_router(state.clone()),
            state,
            _schema: None,
        }
    }

    pub fn memory() -> Self {
        Self::memory_with(|_| {})
    }

    pub fn memory_with(customize: impl FnOnce(&mut Settings)) -> Self {
        let mut settings = fast_settings();
        customize(&mut settings);
        Self::new(AppState::new(settings).expect("valid settings"))
    }

    /// An app on an isolated Postgres schema; `None` without a test database.
    pub async fn postgres() -> Option<Self> {
        let schema = TestSchema::create().await?;
        Some(Self::on_schema(&schema, fast_settings()).await)
    }

    pub async fn on_schema(schema: &TestSchema, settings: Settings) -> Self {
        let store = schema.store(&settings).await;
        let mut app = Self::new(
            AppState::builder(settings)
                .store(store)
                .build()
                .expect("valid settings"),
        );
        app._schema = Some(schema.clone());
        app
    }

    pub fn token(&self, user: &str) -> String {
        self.state.jwt.mint(user).expect("mint").token
    }

    pub async fn send(&self, request: Request<Body>) -> Reply {
        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("infallible");
        let (parts, body) = response.into_parts();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: body.collect().await.expect("body").to_bytes().to_vec(),
        }
    }

    pub async fn call(
        &self,
        method: Method,
        path: &str,
        user: Option<&str>,
        body: Option<&Value>,
    ) -> Reply {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(user) = user {
            request = request.header(
                header::AUTHORIZATION,
                format!("Bearer {}", self.token(user)),
            );
        }
        let body = match body {
            Some(json) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(json).expect("json"))
            }
            None => Body::empty(),
        };
        self.send(request.body(body).expect("request")).await
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.call(Method::GET, path, None, None).await
    }

    pub async fn get_as(&self, user: &str, path: &str) -> Reply {
        self.call(Method::GET, path, Some(user), None).await
    }

    pub async fn post(&self, user: &str, path: &str, body: &Value) -> Reply {
        self.call(Method::POST, path, Some(user), Some(body)).await
    }

    pub async fn post_empty(&self, user: &str, path: &str) -> Reply {
        self.call(Method::POST, path, Some(user), None).await
    }

    /// Creates a match as `user`; returns its id.
    pub async fn create(&self, user: &str, body: &Value) -> String {
        let created = self
            .post(user, "/api/games", body)
            .await
            .ok(StatusCode::CREATED);
        created["gameId"].as_str().expect("gameId").to_owned()
    }

    pub async fn summary(&self, game_id: &str) -> Value {
        self.get(&format!("/api/games/{game_id}"))
            .await
            .ok(StatusCode::OK)
    }

    /// Polls the summary until `predicate` holds; returns it.
    pub async fn until(
        &self,
        game_id: &str,
        what: &str,
        predicate: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = tokio::time::Instant::now() + LONG_WAIT;
        loop {
            let summary = self.summary(game_id).await;
            if predicate(&summary) {
                return summary;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}: {summary}"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub async fn until_tick(&self, game_id: &str, tick: i64) -> Value {
        self.until(game_id, &format!("tick {tick}"), |s| {
            s["tick"].as_i64().unwrap_or(0) >= tick
        })
        .await
    }

    /// Lets a started match run to `tick` (or to its conclusion, whichever comes first),
    /// then stops it. Returns the final summary: `PAUSED` or `CONCLUDED`.
    pub async fn settle(&self, user: &str, game_id: &str, tick: i64) -> Value {
        self.until(game_id, &format!("tick {tick} or the conclusion"), |s| {
            s["tick"].as_i64().unwrap_or(0) >= tick || s["status"] == "CONCLUDED"
        })
        .await;
        // The match may conclude between the read and the pause: 409 is then expected.
        let paused = self
            .post_empty(user, &format!("/api/games/{game_id}/pause"))
            .await;
        assert!(
            paused.status == StatusCode::OK || paused.status == StatusCode::CONFLICT,
            "{:?}",
            String::from_utf8_lossy(&paused.body)
        );
        self.until(game_id, "the match to stop", |s| {
            s["status"] == "PAUSED" || s["status"] == "CONCLUDED"
        })
        .await
    }

    /// Every public event of the match, read through the paged endpoint.
    pub async fn all_events(&self, game_id: &str, page: usize) -> Vec<Value> {
        let mut from = 0;
        let mut all: Vec<Value> = Vec::new();
        loop {
            let body = self
                .get(&format!(
                    "/api/games/{game_id}/events?fromTick={from}&limit={page}"
                ))
                .await
                .ok(StatusCode::OK);
            let events = body["events"].as_array().expect("events").clone();
            let next = body["nextFromTick"].as_i64().expect("nextFromTick");
            assert!(
                events.len() <= page.max(1)
                    || events.iter().all(|e| e["tick"] == events[0]["tick"])
            );
            all.extend(events);
            if next < 0 {
                return all;
            }
            assert!(
                next > from || next == from && page == 0,
                "the cursor advances: {next} after {from}"
            );
            from = next;
        }
    }
}
