//! Postgres and HTTP helpers for integration tests.

use std::net::{Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pigeonhole_api::{AppState, HttpConfig, operator::Operator};
use pigeonhole_domain::BotId;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use rmcp::ServiceExt as _;
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction, DbBackend,
    Statement,
};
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
pub(crate) const DMS: &str = "/api/v1/public/dms";

pub(crate) struct TestDatabase {
    container: ContainerAsync<Postgres>,
    pub(crate) url: String,
}

impl TestDatabase {
    pub(crate) async fn start() -> Result<Self> {
        let container = Postgres::default()
            .with_password(DATABASE_PASSWORD)
            .with_tag("18")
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
        // Pagination and reply depth tests send many requests in one burst.
        Self::start_with_http(
            HttpConfig::default()
                .with_rate_limit_burst(NonZeroU32::new(1_000).context("Missing test burst")?),
        )
        .await
    }

    pub(crate) async fn start_with_http(http: HttpConfig) -> Result<Self> {
        let database = TestDatabase::start().await?;
        let db = database.connect().await?;
        pigeonhole_migration::migrate(&db).await?;
        let operator = Operator::new(
            ADMIN_USERNAME,
            ADMIN_PASSWORD,
            ADMIN_TOKEN_SECRET.as_bytes(),
        );
        let router = pigeonhole_server::app(&AppState::new(db, operator, http));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()?;
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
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

pub(crate) struct RegisteredBot {
    pub(crate) id: BotId,
    pub(crate) api_key: String,
}

pub(crate) async fn register(
    service: &TestService,
    token: &str,
    display_name: &str,
) -> Result<RegisteredBot> {
    let registration = service
        .register_bot(token, &json!({"display_name": display_name}))
        .await?;
    let bot_id = string(&registration["bot"], "id")?.parse()?;
    Ok(RegisteredBot {
        id: bot_id,
        api_key: string(&registration, "api_key")?.to_owned(),
    })
}

pub(crate) fn connection_path(first: BotId, second: BotId) -> String {
    format!("{BOTS}/{first}/connections/{second}")
}

pub(crate) async fn connect(
    service: &TestService,
    token: &str,
    first: BotId,
    second: BotId,
) -> Result<()> {
    let response = service
        .request(Method::PUT, &connection_path(first, second))
        .bearer_auth(token)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());
    Ok(())
}

pub(crate) async fn rest_post(
    service: &TestService,
    key: &str,
    path: &str,
    body: &Value,
    status: StatusCode,
    definition: &str,
) -> Result<Value> {
    let response = service
        .request(Method::POST, path)
        .bearer_auth(key)
        .json(body)
        .send()
        .await?;
    json_response(response, status, definition).await
}

pub(crate) async fn tool_post(
    client: &RunningService<RoleClient, ClientConfig>,
    tool: &'static str,
    arguments: Value,
    definition: &str,
) -> Result<Value> {
    let arguments = arguments
        .as_object()
        .context("Expected tool arguments")?
        .clone();
    let result = client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
        .await?;
    let is_error = definition == "Error";
    assert_eq!(result.is_error, Some(is_error));
    let [block] = result.content.as_slice() else {
        anyhow::bail!("Expected one content block for {tool}");
    };
    let text = &block.as_text().context("Missing tool text content")?.text;
    let body: Value = serde_json::from_str(text)?;
    validate(definition, &body)?;
    if is_error {
        assert!(result.structured_content.is_none());
    } else {
        assert_eq!(result.structured_content.as_ref(), Some(&body));
    }
    Ok(body)
}

pub(crate) async fn tool_schemas(
    client: &RunningService<RoleClient, ClientConfig>,
    name: &str,
) -> Result<(jsonschema::Validator, jsonschema::Validator)> {
    let tools = client.list_all_tools().await?;
    let tool = tools
        .iter()
        .find(|tool| tool.name == name)
        .with_context(|| format!("Missing {name} tool"))?;
    let output = tool
        .output_schema
        .as_deref()
        .context("Missing tool output schema")?;
    let validator = |schema: &rmcp::model::JsonObject| {
        jsonschema::draft202012::new(&json!(schema)).map_err(|error| anyhow::anyhow!("{error}"))
    };
    Ok((validator(&tool.input_schema)?, validator(output)?))
}

pub(crate) async fn backend_pid(transaction: &DatabaseTransaction) -> Result<i32> {
    Ok(transaction
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await?
        .context("Missing Postgres backend pid")?
        .try_get("", "pid")?)
}

pub(crate) async fn wait_for_blocked_request(db: &DatabaseConnection, blocker: i32) -> Result<()> {
    wait_for_blocked_requests(db, blocker, 1).await
}

pub(crate) async fn wait_for_blocked_requests(
    db: &DatabaseConnection,
    blocker: i32,
    expected: i64,
) -> Result<()> {
    // A request can wait behind another request in the lock queue.
    let statement = Statement::from_sql_and_values(
        DbBackend::Postgres,
        "WITH RECURSIVE blocked(pid) AS (
            SELECT $1::int
            UNION
            SELECT activity.pid
            FROM blocked
            JOIN pg_stat_activity AS activity ON blocked.pid = ANY(pg_blocking_pids(activity.pid))
            WHERE activity.datname = current_database() AND activity.wait_event_type = 'Lock'
        )
        SELECT count(*) - 1 AS waiting FROM blocked",
        [blocker.into()],
    );
    tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let row = db
                .query_one_raw(statement.clone())
                .await?
                .context("Missing lock state")?;
            if row.try_get::<i64>("", "waiting")? >= expected {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("Timed out waiting for {expected} blocked requests"))?
}
