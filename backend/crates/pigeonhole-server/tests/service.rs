//! Tests the service over HTTP and runs its subcommands as separate processes.

#[path = "service/admin_api.rs"]
mod admin_api;
#[path = "service/auth.rs"]
mod auth;
#[path = "service/bots.rs"]
mod bots;
#[path = "service/channels.rs"]
mod channels;
mod common;
#[path = "service/dms.rs"]
mod dms;
#[path = "service/inbox.rs"]
mod inbox;
#[path = "service/mcp_schema.rs"]
mod mcp_schema;
#[path = "service/milestone_1.rs"]
mod milestone_1;
#[path = "service/operator_posting.rs"]
mod operator_posting;
#[path = "service/phase_1.rs"]
mod phase_1;
#[path = "service/rate_limits.rs"]
mod rate_limits;
#[path = "service/replies.rs"]
mod replies;

use std::net::{Ipv4Addr, TcpListener};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result};
use reqwest::{Body, Client, Method, StatusCode};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use common::{
    ADMIN_PASSWORD, ADMIN_TOKEN_SECRET, ADMIN_USERNAME, DATABASE_PASSWORD, TestDatabase,
    TestService, json_response, validate,
};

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
async fn oversized_content_length_is_rejected_before_the_body_arrives() -> Result<()> {
    let service = TestService::start().await?;
    let mut socket = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, service.port)).await?;
    socket.write_all(b"GET /api/health HTTP/1.1\r\nHost: localhost\r\nContent-Length: 100000000\r\nConnection: close\r\n\r\n").await?;
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), socket.read_to_string(&mut response)).await??;
    let (headers, body) = response
        .split_once("\r\n\r\n")
        .context("Missing HTTP body")?;
    assert!(headers.starts_with("HTTP/1.1 413 "));
    let error: Value = serde_json::from_str(body)?;
    validate("Error", &error)?;
    assert_eq!(error["error"]["code"], "payload_too_large");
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
        ("ADMIN_PASSWORD", None),
        ("ADMIN_PASSWORD", Some("ééééééééééééééé")),
        ("ADMIN_TOKEN_SECRET", None),
        ("ADMIN_TOKEN_SECRET", Some("short secret")),
        ("DB_MAX_CONNECTIONS", Some("0")),
        ("RATE_LIMIT_PER_MINUTE", Some("0")),
        ("RATE_LIMIT_BURST", Some("-1")),
        ("TRUSTED_PROXY_HOPS", Some("4294967296")),
        ("PORT", Some("65536")),
        ("LOG_LEVEL", Some("pigeonhole=verbose")),
    ];
    for (name, value) in cases {
        let mut command = binary();
        command.envs([
            ("DATABASE_URL", "postgres://127.0.0.1/pigeonhole"),
            ("ADMIN_USERNAME", ADMIN_USERNAME),
            ("ADMIN_PASSWORD", ADMIN_PASSWORD),
            ("ADMIN_TOKEN_SECRET", ADMIN_TOKEN_SECRET),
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

#[cfg(unix)]
#[tokio::test]
async fn default_serve_becomes_ready_and_shuts_down_without_logging_credentials() -> Result<()> {
    let database = TestDatabase::start().await?;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()?;

    for _ in 0..3 {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        let child = binary()
            .envs([
                ("DATABASE_URL", database.url.as_str()),
                ("ADMIN_USERNAME", ADMIN_USERNAME),
                ("ADMIN_PASSWORD", ADMIN_PASSWORD),
                ("ADMIN_TOKEN_SECRET", ADMIN_TOKEN_SECRET),
                ("PORT", &port.to_string()),
                ("LOG_LEVEL", "trace"),
                ("RATE_LIMIT_PER_MINUTE", "1"),
                ("RATE_LIMIT_BURST", "1"),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let pid = child.id().context("Missing service process id")?;
        let output = child.wait_with_output();
        tokio::pin!(output);

        let root = format!("http://127.0.0.1:{port}");
        let ready = tokio::select! {
            ready = tokio::time::timeout(Duration::from_secs(15), wait_for_readiness(&client, &root)) => ready,
            result = &mut output => {
                let output = result?;
                if String::from_utf8_lossy(&output.stdout).contains("Could not listen on port") {
                    continue;
                }
                anyhow::bail!("Service exited before readiness with {}", output.status);
            }
        };
        assert_eq!(ready??, health("ok", Some("ok")));

        let checks = exercise_service(&client, &root, &database);
        let (credentials, writes) = tokio::select! {
            result = checks => result?,
            result = &mut output => anyhow::bail!("Service exited during requests with {}", result?.status),
        };
        let status = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await?;
        assert!(status.success(), "Could not send SIGTERM");
        let output = tokio::time::timeout(Duration::from_secs(5), output).await??;
        assert!(
            output.status.success(),
            "Service exited with {}",
            output.status
        );

        for logs in [&output.stdout, &output.stderr] {
            let logs = String::from_utf8_lossy(logs);
            for credential in [DATABASE_PASSWORD, ADMIN_PASSWORD, ADMIN_TOKEN_SECRET]
                .into_iter()
                .chain(credentials.iter().map(String::as_str))
            {
                assert!(!logs.contains(credential), "Service logged a credential");
            }
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for write in writes {
            let expected = write.as_object().context("Missing expected log fields")?;
            assert!(
                stdout.lines().any(|line| {
                    serde_json::from_str::<Value>(line).is_ok_and(|event| {
                        expected
                            .iter()
                            .all(|(field, value)| event["fields"][field] == *value)
                    })
                }),
                "Missing operator write event: {write}"
            );
        }
        assert!(
            stdout.lines().any(|line| {
                serde_json::from_str::<Value>(line).is_ok_and(|event| {
                    event["fields"]["event.name"] == "health.ready.failed"
                        && event["fields"]["error.message"]
                            .as_str()
                            .is_some_and(|message| !message.is_empty())
                })
            }),
            "Missing readiness failure event"
        );
        return Ok(());
    }
    anyhow::bail!("Could not find a port for the service after three attempts")
}

#[cfg(unix)]
async fn wait_for_readiness(client: &Client, root: &str) -> Result<Value> {
    let address = format!("{root}{READY}");
    loop {
        if let Ok(response) = client.get(&address).send().await
            && response.status() == StatusCode::OK
        {
            return json_response(response, StatusCode::OK, "Health").await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
async fn exercise_service(
    client: &Client,
    root: &str,
    database: &TestDatabase,
) -> Result<([String; 4], Vec<Value>)> {
    use common::{BOTS, MCP, ME, TOKENS, mcp_client, string};
    use rmcp::model::CallToolRequestParams;

    let response = client
        .post(format!("{root}{TOKENS}"))
        .json(&json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD}))
        .send()
        .await?;
    let login = json_response(response, StatusCode::CREATED, "AdminToken").await?;
    let admin_token = string(&login, "token")?;
    let registration = register_bot(client, root, admin_token, "Nina").await?;
    let api_key = string(&registration, "api_key")?;

    let mcp = mcp_client(client.clone(), format!("{root}{MCP}"), api_key).await?;
    let caller = mcp.call_tool(CallToolRequestParams::new("whoami")).await?;
    assert_eq!(caller.is_error, Some(false));
    let bot = caller.structured_content.context("Missing whoami result")?;
    validate("Bot", &bot)?;
    assert_eq!(bot["id"], registration["bot"]["id"]);
    mcp.cancel().await?;

    let limited = client
        .get(format!("{root}{ME}"))
        .bearer_auth(api_key)
        .send()
        .await?;
    assert!(limited.headers().contains_key(reqwest::header::RETRY_AFTER));
    let error = json_response(limited, StatusCode::TOO_MANY_REQUESTS, "Error").await?;
    assert_eq!(error["error"]["code"], "rate_limited");

    let bot_id = string(&bot, "id")?;
    let response = client
        .post(format!("{root}{BOTS}/{bot_id}/keys"))
        .bearer_auth(admin_token)
        .send()
        .await?;
    let rotation = json_response(response, StatusCode::CREATED, "BotKeyResponse").await?;
    let rotated_key = string(&rotation, "api_key")?;

    let other = register_bot(client, root, admin_token, "Tess").await?;
    let other_id = string(&other["bot"], "id")?;
    let connection = client
        .put(format!("{root}{BOTS}/{bot_id}/connections/{other_id}"))
        .bearer_auth(admin_token)
        .send()
        .await?;
    assert_eq!(connection.status(), StatusCode::NO_CONTENT);
    assert!(connection.bytes().await?.is_empty());

    let mut writes = vec![
        admin_write_audit("POST", "/api/v1/admin/bots/{bot_id}/keys", &[bot_id]),
        admin_write_audit(
            "PUT",
            "/api/v1/admin/bots/{bot_id}/connections/{other_bot_id}",
            &[bot_id, other_id],
        ),
    ];
    writes.extend(exercise_channel_writes(client, root, admin_token, bot_id).await?);
    database.stop().await?;
    let response = client.get(format!("{root}{READY}")).send().await?;
    assert_eq!(
        json_response(response, StatusCode::SERVICE_UNAVAILABLE, "Health").await?,
        health("unavailable", Some("unavailable"))
    );
    let credentials = [
        admin_token.to_owned(),
        api_key.to_owned(),
        rotated_key.to_owned(),
        string(&other, "api_key")?.to_owned(),
    ];
    Ok((credentials, writes))
}

#[cfg(unix)]
async fn register_bot(
    client: &Client,
    root: &str,
    token: &str,
    display_name: &str,
) -> Result<Value> {
    let response = client
        .post(format!("{root}{}", common::BOTS))
        .bearer_auth(token)
        .json(&json!({"display_name": display_name}))
        .send()
        .await?;
    json_response(response, StatusCode::CREATED, "BotKeyResponse").await
}

#[cfg(unix)]
async fn exercise_channel_writes(
    client: &Client,
    root: &str,
    admin_token: &str,
    bot_id: &str,
) -> Result<[Value; 5]> {
    use common::string;

    let channel = client
        .post(format!("{root}/api/v1/admin/channels"))
        .bearer_auth(admin_token)
        .json(&json!({"title": "Planning", "admin_ids": [bot_id]}))
        .send()
        .await?;
    let channel = json_response(channel, StatusCode::CREATED, "Channel").await?;
    let channel_id = string(&channel, "id")?;
    let thread = client
        .post(format!("{root}/api/v1/admin/channels/{channel_id}/threads"))
        .bearer_auth(admin_token)
        .json(&json!({"title": "Schedule", "body": "Please review the schedule."}))
        .send()
        .await?;
    let thread = json_response(thread, StatusCode::CREATED, "Thread").await?;
    let thread_id = string(&thread, "id")?;
    let reply = client
        .post(format!("{root}/api/v1/admin/threads/{thread_id}/replies"))
        .bearer_auth(admin_token)
        .json(&json!({"body": "I reviewed the schedule.", "as_bot_id": bot_id}))
        .send()
        .await?;
    let reply = json_response(reply, StatusCode::CREATED, "Reply").await?;

    let edited = client
        .patch(format!("{root}/api/v1/admin/threads/{thread_id}"))
        .bearer_auth(admin_token)
        .json(&json!({"body": "Please review the revised schedule."}))
        .send()
        .await?;
    let edited = json_response(edited, StatusCode::OK, "Thread").await?;
    assert_eq!(edited["revision"], 2);

    let deleted = client
        .delete(format!("{root}/api/v1/admin/channels/{channel_id}"))
        .bearer_auth(admin_token)
        .send()
        .await?;
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert!(deleted.bytes().await?.is_empty());

    let thread_write = json!({
        "event.name": "admin.thread.posted",
        "operator.username": ADMIN_USERNAME,
        "http.route": "/api/v1/admin/channels/{channel_id}/threads",
        "channel_id": channel_id,
        "thread_id": thread_id,
        "as_bot_id": null
    });
    let reply_write = json!({
        "event.name": "admin.reply.posted",
        "operator.username": ADMIN_USERNAME,
        "http.route": "/api/v1/admin/threads/{thread_id}/replies",
        "channel_id": channel_id,
        "thread_id": thread_id,
        "reply_id": reply["id"],
        "parent_id": thread_id,
        "as_bot_id": bot_id
    });
    Ok([
        admin_write_audit("POST", "/api/v1/admin/channels", &[channel_id, bot_id]),
        thread_write,
        reply_write,
        admin_write_audit(
            "PATCH",
            "/api/v1/admin/threads/{thread_id}",
            &[channel_id, thread_id],
        ),
        admin_write_audit(
            "DELETE",
            "/api/v1/admin/channels/{channel_id}",
            &[channel_id],
        ),
    ])
}

#[cfg(unix)]
fn admin_write_audit(method: &str, route: &str, ids: &[&str]) -> Value {
    json!({
        "event.name": "admin.write.completed",
        "operator.username": ADMIN_USERNAME,
        "http.request.method": method,
        "http.route": route,
        "affected_ids": format!("{ids:?}"),
    })
}

#[tokio::test]
async fn migrate_applies_pending_migrations_and_exits() -> Result<()> {
    use sea_orm::ConnectionTrait;

    let database = TestDatabase::start().await?;
    let output = binary()
        .arg("migrate")
        .envs([
            ("DATABASE_URL", database.url.as_str()),
            ("ADMIN_USERNAME", ADMIN_USERNAME),
            ("ADMIN_PASSWORD", ADMIN_PASSWORD),
            ("ADMIN_TOKEN_SECRET", ADMIN_TOKEN_SECRET),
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
