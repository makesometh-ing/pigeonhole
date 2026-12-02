//! Postgres and HTTP helpers for integration tests.

use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use reqwest::header::CONTENT_TYPE;
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use serde_json::{Value, json};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const SCHEMA: &str = include_str!("../../../../schema/pigeonhole.v1.schema.json");
pub(crate) const DATABASE_PASSWORD: &str = "fixture-postgres-password";

pub(crate) struct TestDatabase {
    container: ContainerAsync<Postgres>,
    pub(crate) url: String,
}

impl TestDatabase {
    pub(crate) async fn start() -> Result<Self> {
        let container = Postgres::default()
            .with_password(DATABASE_PASSWORD)
            .with_tag("17")
            .start()
            .await?;
        let host = container.get_host().await?;
        let port = container.get_host_port_ipv4(5432).await?;
        let url = format!("postgres://postgres:{DATABASE_PASSWORD}@{host}:{port}/postgres");
        Ok(Self { container, url })
    }

    pub(crate) async fn connect(&self) -> Result<DatabaseConnection> {
        let mut options = ConnectOptions::new(self.url.clone());
        options.max_connections(2).sqlx_logging(false);
        Ok(Database::connect(options).await?)
    }

    pub(crate) async fn stop(&self) -> Result<()> {
        Ok(self.container.stop().await?)
    }
}

pub(crate) struct TestService {
    task: JoinHandle<std::io::Result<()>>,
    client: Client,
    pub(crate) database: TestDatabase,
    pub(crate) port: u16,
}

impl TestService {
    pub(crate) async fn start() -> Result<Self> {
        let database = TestDatabase::start().await?;
        let db = database.connect().await?;
        pigeonhole_migration::migrate(&db).await?;
        let router = pigeonhole_server::app(pigeonhole_api::AppState::new(db));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?;
        let task = tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self {
            task,
            client,
            database,
            port,
        })
    }

    pub(crate) fn request(&self, method: reqwest::Method, path: &str) -> RequestBuilder {
        self.client
            .request(method, format!("http://127.0.0.1:{}{path}", self.port))
    }
}

impl Drop for TestService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(crate) async fn json_response(
    response: Response,
    status: StatusCode,
    definition: &str,
) -> Result<Value> {
    assert_eq!(response.status(), status);
    assert_eq!(
        response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json; charset=utf-8")
    );
    let body = response.json().await?;
    validate(definition, &body)?;
    Ok(body)
}

fn validate(definition: &str, body: &Value) -> Result<()> {
    let schema: Value = serde_json::from_str(SCHEMA)?;
    let id = schema["$id"].as_str().context("Schema has no id")?;
    let reference = json!({"$ref": format!("{id}#/$defs/{definition}")});
    let registry = jsonschema::Registry::new().add(id, &schema)?.prepare()?;
    let validator = jsonschema::draft202012::options()
        .with_registry(&registry)
        .should_validate_formats(true)
        .build(&reference)
        .map_err(|error| anyhow::anyhow!("Could not load {definition}: {error}"))?;
    let errors: Vec<_> = validator
        .iter_errors(body)
        .map(|error| format!("{} against {}", error.instance_path(), error.schema_path()))
        .collect();
    ensure!(
        errors.is_empty(),
        "{definition} failed schema validation: {}",
        errors.join("; ")
    );
    Ok(())
}
