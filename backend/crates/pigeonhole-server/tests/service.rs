//! HTTP and subcommand tests for the pigeonhole service.

mod common;

use anyhow::{Context, Result};
use reqwest::{Body, Method, StatusCode};
use serde_json::{Value, json};
use tokio::process::Command;

use common::{TestDatabase, TestService, json_response};

const LIVE: &str = "/api/health";
const READY: &str = "/api/health/ready";
const BODY_LIMIT: usize = 64 * 1024;

#[tokio::test]
async fn liveness_returns_version_and_request_id() -> Result<()> {
    let service = TestService::start().await?;
    let first = service
        .request(Method::GET, LIVE)
        .header("x-request-id", "caller-supplied")
        .send()
        .await?;
    let request_id = first
        .headers()
        .get("x-request-id")
        .context("Missing request id")?
        .clone();
    assert_ne!(request_id, "caller-supplied");
    let body = json_response(first, StatusCode::OK, "Health").await?;
    assert_eq!(body, health("ok", None));

    let second = service.request(Method::GET, LIVE).send().await?;
    let second_id = second
        .headers()
        .get("x-request-id")
        .context("Missing request id")?;
    assert_ne!(&request_id, second_id);
    assert_eq!(json_response(second, StatusCode::OK, "Health").await?, body);
    Ok(())
}

#[tokio::test]
async fn readiness_checks_postgres() -> Result<()> {
    let service = TestService::start().await?;
    let ready = service.request(Method::GET, READY).send().await?;
    assert_eq!(
        json_response(ready, StatusCode::OK, "Health").await?,
        health("ok", Some("ok"))
    );
    Ok(())
}

#[tokio::test]
async fn stopped_postgres_fails_readiness_and_preserves_liveness() -> Result<()> {
    let service = TestService::start().await?;
    service.database.stop().await?;

    let ready = service.request(Method::GET, READY).send().await?;
    assert_eq!(
        json_response(ready, StatusCode::SERVICE_UNAVAILABLE, "Health").await?,
        health("unavailable", Some("unavailable"))
    );
    let live = service.request(Method::GET, LIVE).send().await?;
    assert_eq!(
        json_response(live, StatusCode::OK, "Health").await?,
        health("ok", None)
    );
    Ok(())
}

#[tokio::test]
async fn request_bodies_are_limited_to_64_kib() -> Result<()> {
    let service = TestService::start().await?;

    let at_limit = service
        .request(Method::GET, LIVE)
        .body(vec![b'a'; BODY_LIMIT])
        .send()
        .await?;
    json_response(at_limit, StatusCode::OK, "Health").await?;

    let fixed = service
        .request(Method::GET, LIVE)
        .body(vec![b'a'; BODY_LIMIT + 1]);
    let chunks = [
        Ok::<_, std::io::Error>(vec![b'a'; BODY_LIMIT]),
        Ok(vec![b'a']),
    ];
    let chunked = service
        .request(Method::GET, LIVE)
        .header(reqwest::header::TRANSFER_ENCODING, "chunked")
        .body(Body::wrap_stream(futures_util::stream::iter(chunks)));
    for request in [fixed, chunked] {
        let rejected = request.send().await?;
        assert!(rejected.headers().contains_key("x-request-id"));
        let error = json_response(rejected, StatusCode::PAYLOAD_TOO_LARGE, "Error").await?;
        assert_eq!(error["error"]["code"], "payload_too_large");
        assert_eq!(error["error"]["details"], Value::Null);
    }
    Ok(())
}

#[tokio::test]
async fn missing_routes_and_unsupported_methods_return_json_errors() -> Result<()> {
    let service = TestService::start().await?;
    let unknown = service.request(Method::GET, "/api/unknown").send().await?;
    let error = json_response(unknown, StatusCode::NOT_FOUND, "Error").await?;
    assert_eq!(error["error"]["code"], "not_found");
    let unsupported = service.request(Method::POST, LIVE).send().await?;
    assert!(unsupported.headers().contains_key(reqwest::header::ALLOW));
    let error = json_response(unsupported, StatusCode::METHOD_NOT_ALLOWED, "Error").await?;
    assert_eq!(error["error"]["code"], "bad_request");
    Ok(())
}

#[tokio::test]
async fn startup_rejects_invalid_environment_variables() -> Result<()> {
    let cases = [
        ("DATABASE_URL", None),
        ("DATABASE_URL", Some("postgres://127.0.0.1:invalid/test")),
        ("DATABASE_URL", Some("sqlite:///test")),
        ("ADMIN_USERNAME", None),
        ("ADMIN_USERNAME", Some(" ")),
        ("ADMIN_USERNAME", Some("operator:example")),
        ("ADMIN_PASSWORD", None),
        ("ADMIN_PASSWORD", Some("ééééééééééééééé")),
        ("DB_MAX_CONNECTIONS", Some("0")),
        ("PORT", Some("65536")),
        ("LOG_LEVEL", Some("pigeonhole=verbose")),
    ];
    for (name, value) in cases {
        let mut command = binary();
        command.envs([
            ("DATABASE_URL", "postgres://127.0.0.1/pigeonhole"),
            ("ADMIN_USERNAME", "operator"),
            ("ADMIN_PASSWORD", "éééééééééééééééé"),
        ]);
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
        let output = command.output().await?;
        assert_eq!(output.status.code(), Some(1), "Case {name}={value:?}");
        let log: Value = serde_json::from_slice(&output.stdout)?;
        let diagnostic = log["fields"]["error.message"]
            .as_str()
            .context("Missing startup error")?;
        assert!(
            diagnostic.starts_with(name),
            "Case {name}={value:?}: {diagnostic}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn migrate_applies_pending_migrations_and_exits() -> Result<()> {
    use sea_orm::ConnectionTrait;

    let database = TestDatabase::start().await?;
    let output = binary()
        .arg("migrate")
        .envs([
            ("DATABASE_URL", database.url.as_str()),
            ("ADMIN_USERNAME", "operator"),
            ("ADMIN_PASSWORD", "éééééééééééééééé"),
        ])
        .output()
        .await?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let db = database.connect().await?;
    db.execute_unprepared("SELECT 1 FROM seaql_migrations")
        .await?;
    Ok(())
}

#[tokio::test]
async fn healthcheck_uses_liveness_with_postgres_stopped() -> Result<()> {
    let service = TestService::start().await?;
    service.database.stop().await?;
    let output = binary()
        .arg("healthcheck")
        .env("PORT", service.port.to_string())
        .output()
        .await?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(())
}

fn health(status: &str, database: Option<&str>) -> Value {
    json!({
        "status": status,
        "version": env!("CARGO_PKG_VERSION"),
        "database": database,
    })
}

fn binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_pigeonhole"));
    command.env_clear().kill_on_drop(true);
    command
}
