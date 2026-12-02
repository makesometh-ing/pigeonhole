//! Subcommands for the pigeonhole service.

mod config;

use std::env;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use mimalloc::MiMalloc;
use sea_orm::Database;
use tokio::net::TcpListener;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use crate::config::Config;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[derive(Clone, Copy)]
enum Command {
    Serve,
    Migrate,
    Healthcheck,
}

#[tokio::main]
async fn main() -> ExitCode {
    let filter = config::log_filter();
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            filter
                .as_ref()
                .map_or_else(|_| EnvFilter::new("error"), Clone::clone),
        )
        .init();

    match run(filter).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            error!(
                name: "service.command.failed",
                { error.message = %format_args!("{error:#}") },
                "Command failed."
            );
            ExitCode::FAILURE
        }
    }
}

async fn run(filter: Result<EnvFilter>) -> Result<()> {
    filter?;
    let command = command()?;
    if matches!(command, Command::Healthcheck) {
        return healthcheck(config::port()?).await;
    }

    let config = Config::from_env()?;
    let db = Database::connect(config.database)
        .await
        .context("Could not connect to Postgres")?;
    pigeonhole_migration::migrate(&db)
        .await
        .context("Could not apply Postgres migrations")?;

    if matches!(command, Command::Serve) {
        let address = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, config.port);
        let listener = TcpListener::bind(address)
            .await
            .with_context(|| format!("Could not listen on port {}", config.port))?;
        info!(
            name: "service.listening",
            { server.port = config.port },
            "Service is listening."
        );
        axum::serve(listener, pigeonhole_api::router(db))
            .await
            .context("Could not serve HTTP")?;
    }
    Ok(())
}

fn command() -> Result<Command> {
    let mut args = env::args_os().skip(1);
    let arg = args.next();
    ensure!(
        args.next().is_none(),
        "Expected one of serve, migrate, or healthcheck"
    );
    match arg.as_deref().map(std::ffi::OsStr::to_str) {
        None | Some(Some("serve")) => Ok(Command::Serve),
        Some(Some("migrate")) => Ok(Command::Migrate),
        Some(Some("healthcheck")) => Ok(Command::Healthcheck),
        _ => bail!("Expected one of serve, migrate, or healthcheck"),
    }
}

async fn healthcheck(port: u16) -> Result<()> {
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()?
        .get(format!("http://127.0.0.1:{port}/api/health"))
        .send()
        .await
        .context("Could not call the liveness endpoint")?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Liveness endpoint returned {}",
        response.status()
    );
    Ok(())
}
