//! The `stellar-server` binary: load + validate configuration, initialise telemetry, serve.

#![forbid(unsafe_code)]

use std::process::ExitCode;

use stellar_server::{Settings, http, telemetry};

/// Exit code for configuration errors (distinct from runtime failures).
const EXIT_CONFIG: u8 = 2;

#[tokio::main]
async fn main() -> ExitCode {
    let settings = match Settings::load().and_then(|s| s.validate().map(|()| s)) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("stellar-server: {error}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    if let Err(error) = telemetry::init_tracing(&settings.log) {
        eprintln!("stellar-server: {error}");
        return ExitCode::from(EXIT_CONFIG);
    }
    // `Settings` redacts every secret in its Debug output.
    tracing::debug!(?settings, "configuration loaded");
    if settings.auth.dev_login {
        tracing::warn!(
            "auth.dev_login is ON: username-only login and X-Owner-Token are accepted — never use in production"
        );
    }
    match http::serve(settings).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "server failed");
            eprintln!("stellar-server: {error}");
            ExitCode::FAILURE
        }
    }
}
