//! Environment variables for the service and its subcommands.

use std::env::{self, VarError};
use std::num::{NonZeroU16, NonZeroU32};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use pigeonhole_api::{HttpConfig, operator::Operator};
use sea_orm::ConnectOptions;
use sqlx::postgres::PgConnectOptions;
use tracing_subscriber::EnvFilter;

// See spec section 14.3.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);

// See spec section 12.1.
const MIN_PASSWORD_CODE_POINTS: usize = 16;
const MIN_TOKEN_SECRET_BYTES: usize = 32;

// See spec section 15.3.
const DEFAULT_MAX_CONNECTIONS: NonZeroU32 = NonZeroU32::new(10).unwrap();
const DEFAULT_PORT: &str = "8080";

pub(crate) struct Config {
    pub(crate) database: ConnectOptions,
    pub(crate) port: u16,
    pub(crate) operator: Operator,
    pub(crate) http: HttpConfig,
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
            !username.trim().is_empty(),
            "ADMIN_USERNAME must contain a non-whitespace character"
        );
        let password = required("ADMIN_PASSWORD")?;
        ensure!(
            password.chars().count() >= MIN_PASSWORD_CODE_POINTS,
            "ADMIN_PASSWORD must contain at least {MIN_PASSWORD_CODE_POINTS} Unicode code points"
        );
        let secret = required("ADMIN_TOKEN_SECRET")?;
        ensure!(
            secret.len() >= MIN_TOKEN_SECRET_BYTES,
            "ADMIN_TOKEN_SECRET must contain at least {MIN_TOKEN_SECRET_BYTES} bytes"
        );

        let max_connections =
            positive_integer("DB_MAX_CONNECTIONS")?.unwrap_or(DEFAULT_MAX_CONNECTIONS);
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
            operator: Operator::new(&username, &password, secret.as_bytes()),
            http: http_config()?,
        })
    }
}

pub(crate) fn port() -> Result<u16> {
    let port = read("PORT")?
        .as_deref()
        .unwrap_or(DEFAULT_PORT)
        .parse::<NonZeroU16>()
        .context("PORT must be between 1 and 65535")?;
    Ok(port.get())
}

fn http_config() -> Result<HttpConfig> {
    let mut http = HttpConfig::default();
    if let Some(rate) = positive_integer("RATE_LIMIT_PER_MINUTE")? {
        http = http.with_rate_limit_per_minute(rate);
    }
    if let Some(burst) = positive_integer("RATE_LIMIT_BURST")? {
        http = http.with_rate_limit_burst(burst);
    }
    if let Some(hops) = read("TRUSTED_PROXY_HOPS")? {
        let hops = hops
            .parse()
            .context("TRUSTED_PROXY_HOPS must be a 32-bit unsigned integer")?;
        http = http.with_trusted_proxy_hops(hops);
    }
    Ok(http)
}

fn positive_integer(name: &str) -> Result<Option<NonZeroU32>> {
    read(name)?
        .map(|value| value.parse())
        .transpose()
        .with_context(|| format!("{name} must be a positive 32-bit unsigned integer"))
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
