//! Connection pool, migrations and readiness.

use std::str::FromStr;
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};

use crate::error::Result;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Pool and session tuning. `Default` is sized for one server instance.
#[derive(Clone)]
pub struct DatabaseConfig {
    /// `postgres://user:password@host:port/database[?sslmode=...]`.
    pub url: String,
    /// Upper bound of pooled connections.
    pub max_connections: u32,
    /// Connections kept open while idle.
    pub min_connections: u32,
    /// How long a caller waits for a free connection before
    /// `sqlx::Error::PoolTimedOut` (a transient error).
    pub acquire_timeout: Duration,
    /// Server-side `statement_timeout` of every session; `None` = unlimited.
    pub statement_timeout: Option<Duration>,
    /// Server-side `lock_timeout` of every session; `None` = unlimited.
    pub lock_timeout: Option<Duration>,
    /// Idle connections are closed after this long.
    pub idle_timeout: Option<Duration>,
    /// Connections are recycled after this long.
    pub max_lifetime: Option<Duration>,
    /// `application_name` shown in `pg_stat_activity`.
    pub application_name: String,
    /// Schema to run in (`search_path`); `None` = the role's default. The
    /// migrations and every query use unqualified names.
    pub schema: Option<String>,
}

impl DatabaseConfig {
    /// Defaults for `url` with a pool of `max_connections`.
    #[must_use]
    pub fn new(url: impl Into<String>, max_connections: u32) -> Self {
        Self {
            url: url.into(),
            max_connections: max_connections.max(1),
            min_connections: 0,
            acquire_timeout: Duration::from_secs(5),
            statement_timeout: Some(Duration::from_secs(30)),
            lock_timeout: Some(Duration::from_secs(10)),
            idle_timeout: Some(Duration::from_secs(600)),
            max_lifetime: Some(Duration::from_secs(1800)),
            application_name: "stellar-server".to_owned(),
            schema: None,
        }
    }
}

impl std::fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The URL carries the password: never print it.
        f.debug_struct("DatabaseConfig")
            .field("url", &"<redacted>")
            .field("max_connections", &self.max_connections)
            .field("min_connections", &self.min_connections)
            .field("acquire_timeout", &self.acquire_timeout)
            .field("statement_timeout", &self.statement_timeout)
            .field("lock_timeout", &self.lock_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_lifetime", &self.max_lifetime)
            .field("application_name", &self.application_name)
            .field("schema", &self.schema)
            .finish()
    }
}

/// A handle to the PostgreSQL store. Cheap to clone (it is a pool handle).
#[derive(Debug, Clone)]
pub struct Database {
    pool: PgPool,
}

impl Database {
    /// Connects with default tuning and verifies the server is reachable.
    ///
    /// # Errors
    /// [`crate::Error::Database`] if the URL is malformed or no connection can
    /// be established within the acquire timeout.
    pub async fn connect(url: &str, max_connections: u32) -> Result<Self> {
        Self::connect_with(DatabaseConfig::new(url, max_connections)).await
    }

    /// Connects with explicit tuning and verifies the server is reachable.
    ///
    /// # Errors
    /// As [`Database::connect`].
    #[tracing::instrument(name = "db.connect", skip_all, err)]
    pub async fn connect_with(config: DatabaseConfig) -> Result<Self> {
        let mut options =
            PgConnectOptions::from_str(&config.url)?.application_name(&config.application_name);
        let mut session: Vec<(&str, String)> = Vec::new();
        if let Some(timeout) = config.statement_timeout {
            session.push(("statement_timeout", timeout.as_millis().to_string()));
        }
        if let Some(timeout) = config.lock_timeout {
            session.push(("lock_timeout", timeout.as_millis().to_string()));
        }
        if let Some(schema) = &config.schema {
            session.push(("search_path", schema.clone()));
        }
        if !session.is_empty() {
            options = options.options(session);
        }

        let pool = PgPoolOptions::new()
            .max_connections(config.max_connections.max(1))
            .min_connections(config.min_connections.min(config.max_connections.max(1)))
            .acquire_timeout(config.acquire_timeout)
            .idle_timeout(config.idle_timeout)
            .max_lifetime(config.max_lifetime)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }

    /// Wraps an existing pool (the caller owns its tuning).
    #[must_use]
    pub fn from_pool(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Applies the embedded migrations. Idempotent, and safe to call from
    /// several instances at once (sqlx serialises them with an advisory lock).
    /// Call once on boot, before serving.
    ///
    /// # Errors
    /// [`crate::Error::Migrate`] if a migration fails or the applied history
    /// does not match the embedded one.
    #[tracing::instrument(name = "db.migrate", skip_all, err)]
    pub async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    /// Readiness probe: one round trip on a pooled connection.
    ///
    /// # Errors
    /// [`crate::Error::Database`] if no connection is available in time or the
    /// server does not answer.
    pub async fn ping(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    /// The underlying pool.
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Closes the pool, waiting for checked-out connections to be returned.
    /// Part of graceful shutdown.
    pub async fn close(&self) {
        self.pool.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_debug_never_prints_the_url() {
        let config = DatabaseConfig::new("postgres://stellar:hunter2@db.internal/stellar", 0);
        let printed = format!("{config:?}");
        assert!(!printed.contains("hunter2"), "{printed}");
        assert!(!printed.contains("db.internal"), "{printed}");
        assert_eq!(
            config.max_connections, 1,
            "a pool needs at least one connection"
        );
    }

    #[tokio::test]
    async fn a_malformed_url_is_a_database_error_not_a_panic() {
        let error = Database::connect("not a url", 1).await.unwrap_err();
        assert!(matches!(error, crate::Error::Database(_)), "{error}");
        assert!(!error.is_transient());
    }
}
