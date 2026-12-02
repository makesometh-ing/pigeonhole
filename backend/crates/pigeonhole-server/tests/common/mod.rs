//! Postgres and HTTP helpers for integration tests.

use std::net::Ipv4Addr;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pigeonhole_api::{AppState, operator::Operator};
use reqwest::header::CONTENT_TYPE;
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use rmcp::ServiceExt as _;
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use serde_json::{Value, json};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::postgres::Postgres;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const SCHEMA: &str = include_str!("../../../../schema/pigeonhole.v1.schema.json");
pub(crate) const DATABASE_PASSWORD: &str = "fixture-postgres-password";
pub(crate) const ADMIN_USERNAME: &str = "operator";
pub(crate) const ADMIN_PASSWORD: &str = "éééééééééééééééé";
pub(crate) const ADMIN_TOKEN_SECRET: &str = "test fixture seed for admin token signatures";
pub(crate) const TOKENS: &str = "/api/v1/admin/tokens";
pub(crate) const BOTS: &str = "/api/v1/admin/bots";
pub(crate) const ME: &str = "/api/v1/public/me";
pub(crate) const MCP: &str = "/api/mcp";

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
        options
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(2))
            .sqlx_logging(false);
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
        let operator = Operator::new(
            ADMIN_USERNAME,
            ADMIN_PASSWORD,
            ADMIN_TOKEN_SECRET.as_bytes(),
        );
        let router = pigeonhole_server::app(AppState::new(db, operator));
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
        self.client.request(method, self.url(path))
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub(crate) fn login_request(&self) -> RequestBuilder {
        self.request(reqwest::Method::POST, TOKENS)
            .json(&json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}))
    }

    pub(crate) async fn login(&self) -> Result<String> {
        let response = self.login_request().send().await?;
        let body = json_response(response, StatusCode::CREATED, "AdminToken").await?;
        Ok(string(&body, "token")?.to_owned())
    }

    pub(crate) async fn register_bot(&self, token: &str, body: &Value) -> Result<Value> {
        let response = self
            .request(reqwest::Method::POST, BOTS)
            .bearer_auth(token)
            .json(body)
            .send()
            .await?;
        json_response(response, StatusCode::CREATED, "BotKeyResponse").await
    }

    pub(crate) async fn mcp(&self, key: &str) -> Result<RunningService<RoleClient, ClientConfig>> {
        mcp_client(self.client.clone(), self.url(MCP), key).await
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

pub(crate) async fn mcp_client(
    client: Client,
    url: String,
    key: &str,
) -> Result<RunningService<RoleClient, ClientConfig>> {
    let config = StreamableHttpClientTransportConfig::with_uri(url).auth_header(key);
    let transport = StreamableHttpClientTransport::with_client(client, config);
    Ok(ClientConfig::default().serve(transport).await?)
}

pub(crate) fn string<'a>(body: &'a Value, field: &str) -> Result<&'a str> {
    body[field]
        .as_str()
        .with_context(|| format!("Missing {field}"))
}

pub(crate) fn validate(definition: &str, body: &Value) -> Result<()> {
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
