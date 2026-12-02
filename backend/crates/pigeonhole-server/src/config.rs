//! Environment variables for the service and its subcommands.

use std::env::{self, VarError};
use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use sea_orm::ConnectOptions;
use sqlx::postgres::PgConnectOptions;
use tracing_subscriber::EnvFilter;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) struct Config {
    pub(crate) database: ConnectOptions,
    pub(crate) port: u16,
}

impl Config {
    pub(crate) fn from_env() -> Result<Self> {
        let url = required("DATABASE_URL")?;
        ensure!(
            (url.starts_with("postgres://") || url.starts_with("postgresql://"))
                && url.parse::<PgConnectOptions>().is_ok(),
            "DATABASE_URL must be a Postgres connection URL"
        );

        let username = required("ADMIN_USERNAME")?;
        ensure!(
            !username.trim().is_empty()
                && !username.contains(':')
                && !username.chars().any(char::is_control),
            "ADMIN_USERNAME must be nonblank and may not contain a colon or control characters"
        );
        let password = required("ADMIN_PASSWORD")?;
        ensure!(
            password.chars().count() >= 16,
            "ADMIN_PASSWORD must contain at least 16 characters"
        );

        let max_connections = read("DB_MAX_CONNECTIONS")?
            .unwrap_or_else(|| "10".to_owned())
            .parse::<NonZeroU32>()
            .context("DB_MAX_CONNECTIONS must be a positive 32-bit integer")?;
        let mut database = ConnectOptions::new(url);
        database
            .max_connections(max_connections.get())
            .connect_timeout(CONNECT_TIMEOUT)
            .acquire_timeout(CONNECT_TIMEOUT)
            .idle_timeout(IDLE_TIMEOUT)
            .sqlx_logging(false);

        Ok(Self {
            database,
            port: port()?,
        })
    }
}

pub(crate) fn port() -> Result<u16> {
    let port = read("PORT")?
        .unwrap_or_else(|| "8080".to_owned())
        .parse::<NonZeroU16>()
        .context("PORT must be between 1 and 65535")?;
    Ok(port.get())
}

pub(crate) fn log_filter() -> Result<EnvFilter> {
    let level = read("LOG_LEVEL")?.unwrap_or_else(|| "info".to_owned());
    ensure!(
        !level.trim().is_empty(),
        "LOG_LEVEL must be a tracing filter"
    );
    EnvFilter::builder()
        .with_regex(false)
        .parse(level)
        .context("LOG_LEVEL must be a tracing filter")
}

fn required(name: &str) -> Result<String> {
    read(name)?.with_context(|| format!("{name} must be set"))
}

fn read(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8"),
    }
}
