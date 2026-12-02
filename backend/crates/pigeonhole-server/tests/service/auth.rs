//! Operator login, bot registration, Bearer authentication, and MCP identity.

use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, TimeDelta, Utc};
use hmac::{Hmac, KeyInit, Mac};
use pigeonhole_domain::BotId;
use pigeonhole_entity::{api_key, bot};
use reqwest::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN};
use reqwest::{Method, StatusCode};
use rmcp::model::CallToolRequestParams;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter, Set};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::common::{
    ADMIN_PASSWORD, ADMIN_TOKEN_SECRET, ADMIN_USERNAME, BOTS, MCP, ME, TOKENS, TestService,
    json_response, string, validate,
};

#[tokio::test]
async fn login_rejects_invalid_bodies() -> Result<()> {
    let service = TestService::start().await?;
    let malformed = service
        .request(Method::POST, TOKENS)
        .header(CONTENT_TYPE, "application/json")
        .body("{")
        .send()
        .await?;
    let error = json_response(malformed, StatusCode::BAD_REQUEST, "Error").await?;
    assert_eq!(error["error"]["code"], "bad_request");

    for (body, field) in [
        (
            json!({"username": "", "password": ADMIN_PASSWORD}),
            "username",
        ),
        (
            json!({"username": ADMIN_USERNAME, "password": ""}),
            "password",
        ),
        (json!({"username": ADMIN_USERNAME}), "password"),
        (
            json!({"username": ADMIN_USERNAME, "password": ADMIN_PASSWORD, "extra": true}),
            "extra",
        ),
    ] {
        let response = service
            .request(Method::POST, TOKENS)
            .json(&body)
            .send()
            .await?;
        let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(error["error"]["details"][0]["field"], field);
    }
    Ok(())
}

#[tokio::test]
async fn caller_lookup_reports_an_internal_error_when_postgres_stops() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let registration = service
        .register_bot(&token, &json!({"display_name": "Nina"}))
        .await?;
    service.database.stop().await?;

    let response = service
        .request(Method::GET, ME)
        .bearer_auth(string(&registration, "api_key")?)
        .send()
        .await?;
    let request_id = response
        .headers()
        .get("x-request-id")
        .context("Missing request id")?
        .to_str()?
        .to_owned();
    let error = json_response(response, StatusCode::INTERNAL_SERVER_ERROR, "Error").await?;
    assert_eq!(error["error"]["code"], "internal");
    assert!(string(&error["error"], "message")?.contains(&request_id));
    Ok(())
}

#[tokio::test]
async fn login_issues_a_signed_token_with_a_twelve_hour_expiry() -> Result<()> {
    let service = TestService::start().await?;

    for credentials in [
        json!({"username": "other", "password": ADMIN_PASSWORD}),
        json!({"username": ADMIN_USERNAME, "password": "wrong"}),
    ] {
        let response = service
            .request(Method::POST, TOKENS)
            .json(&credentials)
            .send()
            .await?;
        unauthorized(response).await?;
    }

    let before = Utc::now().timestamp();
    let response = service.login_request().send().await?;
    assert_eq!(
        response
            .headers()
            .get(CACHE_CONTROL)
            .context("Missing Cache-Control")?,
        "no-store"
    );
    let body = json_response(response, StatusCode::CREATED, "AdminToken").await?;
    let expires_at = DateTime::parse_from_rfc3339(string(&body, "expires_at")?)?;
    let lifetime = TimeDelta::hours(12).num_seconds();
    assert!(
        (before + lifetime..=Utc::now().timestamp() + lifetime).contains(&expires_at.timestamp())
    );
    let expected = signed_token(ADMIN_TOKEN_SECRET.as_bytes(), expires_at.timestamp())?;
    assert!(
        string(&body, "token")? == expected,
        "Unexpected admin token signature or payload"
    );
    Ok(())
}

#[tokio::test]
async fn registration_requires_a_valid_admin_token() -> Result<()> {
    let service = TestService::start().await?;
    let request = service
        .request(Method::POST, BOTS)
        .json(&json!({"display_name": "Nina"}));
    unauthorized(
        request
            .try_clone()
            .context("Could not clone request")?
            .send()
            .await?,
    )
    .await?;

    let now = Utc::now().timestamp();
    let expired = signed_token(ADMIN_TOKEN_SECRET.as_bytes(), now - 1)?;
    let foreign = signed_token(b"another admin token signing key in tests", now + 3600)?;
    for token in [expired, foreign] {
        unauthorized(
            request
                .try_clone()
                .context("Could not clone request")?
                .bearer_auth(token)
                .send()
                .await?,
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn registration_returns_the_key_once_and_stores_its_hash() -> Result<()> {
    let service = TestService::start().await?;
    let admin_token = service.login().await?;
    let registration = service
        .register_bot(
            &admin_token,
            &json!({"display_name": "Nina", "description": "Test bot"}),
        )
        .await?;
    let registered = &registration["bot"];
    let id = string(registered, "id")?.parse::<BotId>()?;
    assert_eq!(id.uuid().get_version_num(), 7);
    assert_eq!(registered["display_name"], "Nina");
    assert_eq!(registered["description"], "Test bot");
    assert_eq!(registered["connections"], json!([]));
    assert_eq!(registered["disabled_at"], Value::Null);
    assert_eq!(registered["key_created_at"], registered["created_at"]);
    assert_eq!(registered["created_at"], registered["updated_at"]);
    assert!(string(registered, "created_at")?.ends_with('Z'));
    assert_eq!(string(registered, "created_at")?.len(), 24);

    let key = string(&registration, "api_key")?;
    let suffix = key.strip_prefix("phk_").context("Missing API key prefix")?;
    assert_eq!(suffix.len(), 43);
    assert_eq!(URL_SAFE_NO_PAD.decode(suffix)?.len(), 32);
    let db = service.database.connect().await?;
    let stored = api_key::Entity::find()
        .filter(api_key::Column::BotId.eq(id.uuid()))
        .one(&db)
        .await?
        .context("Missing API key row")?;
    assert!(
        stored.key_hash == Sha256::digest(key).to_vec(),
        "Unexpected stored API key hash"
    );
    assert_eq!(stored.revoked_at, None);

    let me = json_response(
        service
            .request(Method::GET, ME)
            .bearer_auth(key)
            .send()
            .await?,
        StatusCode::OK,
        "Bot",
    )
    .await?;
    assert_eq!(
        me,
        json!({
            "id": registered["id"],
            "display_name": "Nina",
            "description": "Test bot",
            "created_at": registered["created_at"],
            "updated_at": registered["updated_at"],
        })
    );
    Ok(())
}

#[tokio::test]
async fn credentials_are_checked_on_each_api() -> Result<()> {
    let service = TestService::start().await?;
    let admin_token = service.login().await?;
    let registration = service
        .register_bot(&admin_token, &json!({"display_name": "Nina"}))
        .await?;
    let key = string(&registration, "api_key")?;
    let id = string(&registration["bot"], "id")?.parse::<BotId>()?;
    let unknown = format!("phk_{}", "A".repeat(43));

    unauthorized(
        service
            .request(Method::POST, BOTS)
            .bearer_auth(key)
            .json(&json!({"display_name": "Nina"}))
            .send()
            .await?,
    )
    .await?;

    unauthorized(service.request(Method::GET, ME).send().await?).await?;
    unauthorized(mcp_initialize(&service).send().await?).await?;
    for rejected in [&unknown, &admin_token] {
        unauthorized(
            service
                .request(Method::GET, ME)
                .bearer_auth(rejected)
                .send()
                .await?,
        )
        .await?;
        unauthorized(
            mcp_initialize(&service)
                .bearer_auth(rejected)
                .send()
                .await?,
        )
        .await?;
    }

    let db = service.database.connect().await?;
    let mut bot = bot::Entity::find_by_id(id.uuid())
        .one(&db)
        .await?
        .context("Missing bot row")?
        .into_active_model();
    bot.disabled_at = Set(Some(Utc::now()));
    let mut bot = bot.update(&db).await?.into_active_model();
    unauthorized(
        service
            .request(Method::GET, ME)
            .bearer_auth(key)
            .send()
            .await?,
    )
    .await?;
    unauthorized(mcp_initialize(&service).bearer_auth(key).send().await?).await?;

    bot.disabled_at = Set(None);
    bot.update(&db).await?;
    let mut revoked = api_key::Entity::find()
        .filter(api_key::Column::BotId.eq(id.uuid()))
        .one(&db)
        .await?
        .context("Missing API key row")?
        .into_active_model();
    revoked.revoked_at = Set(Some(Utc::now()));
    revoked.update(&db).await?;
    unauthorized(
        service
            .request(Method::GET, ME)
            .bearer_auth(key)
            .send()
            .await?,
    )
    .await?;
    unauthorized(mcp_initialize(&service).bearer_auth(key).send().await?).await?;
    Ok(())
}

#[tokio::test]
async fn registration_validates_body_and_fields() -> Result<()> {
    let service = TestService::start().await?;
    let admin_token = service.login().await?;
    let request = service
        .request(Method::POST, BOTS)
        .bearer_auth(&admin_token);

    let malformed_json = request
        .try_clone()
        .context("Could not clone request")?
        .header(CONTENT_TYPE, "application/json")
        .body("{")
        .send()
        .await?;
    let wrong_type = request
        .try_clone()
        .context("Could not clone request")?
        .body(r#"{"display_name":"Nina"}"#)
        .send()
        .await?;
    for response in [malformed_json, wrong_type] {
        let error = json_response(response, StatusCode::BAD_REQUEST, "Error").await?;
        assert_eq!(error["error"]["code"], "bad_request");
    }

    for (body, fields) in [
        (json!({}), vec!["display_name"]),
        (json!({"display_name": 7}), vec!["display_name"]),
        (
            json!({"display_name": "Nina", "description": null}),
            vec!["description"],
        ),
        (
            json!({"display_name": "é".repeat(81), "description": "x".repeat(1001)}),
            vec!["display_name", "description"],
        ),
        (
            json!({"display_name": "", "description": "\0"}),
            vec!["display_name", "description"],
        ),
    ] {
        let response = request
            .try_clone()
            .context("Could not clone request")?
            .json(&body)
            .send()
            .await?;
        let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        let details = error["error"]["details"]
            .as_array()
            .context("Missing validation details")?;
        let actual = details
            .iter()
            .map(|detail| string(detail, "field"))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(actual, fields);
        if body["display_name"]
            .as_str()
            .is_some_and(|name| name.chars().count() > 80)
        {
            assert_eq!(
                details[0]["problem"],
                "Must contain 1 to 80 Unicode code points."
            );
            assert_eq!(
                details[1]["problem"],
                "Must contain 0 to 1000 Unicode code points."
            );
        }
    }

    service
        .register_bot(
            &admin_token,
            &json!({"display_name": "é".repeat(80), "description": "é".repeat(1000)}),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn whoami_returns_the_same_bot_as_rest() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let mut identities = Vec::new();
    for _ in 0..2 {
        let registration = service
            .register_bot(&token, &json!({"display_name": "Nina"}))
            .await?;
        let key = string(&registration, "api_key")?;
        let initialized = mcp_initialize(&service)
            .bearer_auth(key)
            .header(HOST, "pigeonhole.example")
            .send()
            .await?;
        assert_eq!(initialized.status(), StatusCode::OK);
        assert_eq!(
            initialized
                .headers()
                .get(CONTENT_TYPE)
                .context("Missing Content-Type")?,
            "application/json"
        );
        assert!(!initialized.headers().contains_key("mcp-session-id"));
        let initialized: Value = initialized.json().await?;
        assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");

        let client = service.mcp(key).await?;
        let info = client
            .peer_info()
            .context("Missing MCP server information")?;
        let implementation = info
            .server_info
            .as_ref()
            .context("Missing MCP implementation")?;
        assert_eq!(implementation.name, "pigeonhole");
        assert_eq!(implementation.version, env!("CARGO_PKG_VERSION"));
        let instructions = info
            .instructions
            .as_deref()
            .context("Missing MCP instructions")?;
        for step in [
            "300 seconds",
            "inbox_summary",
            "list_inbox",
            "next_cursor",
            "mark_done",
            "stale",
        ] {
            assert!(
                instructions.contains(step),
                "Missing poll instruction for {step}"
            );
        }
        let tools = client.list_all_tools().await?;
        let tool = tools
            .iter()
            .find(|tool| tool.name == "whoami")
            .context("Missing whoami tool")?;
        let output_schema = serde_json::to_value(
            tool.output_schema
                .as_ref()
                .context("Missing whoami output schema")?,
        )?;
        let result = client
            .call_tool(CallToolRequestParams::new("whoami"))
            .await?;
        assert_eq!(result.is_error, Some(false));
        let content = result
            .structured_content
            .context("Missing whoami structured content")?;
        validate("Bot", &content)?;
        let validator = jsonschema::draft202012::new(&output_schema)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        assert!(validator.is_valid(&content));
        let [block] = result.content.as_slice() else {
            anyhow::bail!("Expected one content block");
        };
        let text_json = &block.as_text().context("Missing whoami text content")?.text;
        assert_eq!(serde_json::from_str::<Value>(text_json)?, content);

        let rest = json_response(
            service
                .request(Method::GET, ME)
                .bearer_auth(key)
                .send()
                .await?,
            StatusCode::OK,
            "Bot",
        )
        .await?;
        assert_eq!(content, rest);
        assert_eq!(content["id"], registration["bot"]["id"]);
        identities.push(content);
        client.cancel().await?;
    }
    assert_ne!(identities[0]["id"], identities[1]["id"]);
    Ok(())
}

#[tokio::test]
async fn mcp_transport_errors_have_plain_text_bodies() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let registration = service
        .register_bot(&token, &json!({"display_name": "Nina"}))
        .await?;
    let key = string(&registration, "api_key")?;
    let response = mcp_initialize(&service)
        .bearer_auth(key)
        .header(ORIGIN, "https://pigeonhole.example")
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.text().await?,
        "Forbidden: Origin header is not allowed"
    );

    let response = service
        .request(Method::GET, MCP)
        .bearer_auth(key)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.text().await?, "Method Not Allowed");
    Ok(())
}

#[tokio::test]
async fn whoami_returns_rest_errors_as_tool_errors() -> Result<()> {
    use axum::routing::get;

    let error = json!({"error": {"code": "forbidden", "message": "Forbidden.", "details": null}});
    let rest = axum::Router::new().route(
        "/api/v1/public/me",
        get({
            let error = error.clone();
            move || async move { (StatusCode::FORBIDDEN, axum::Json(error)) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}{MCP}", listener.local_addr()?);
    let task = tokio::spawn(axum::serve(listener, pigeonhole_mcp::router(rest)).into_future());

    let result = async {
        let client = super::common::mcp_client(reqwest::Client::new(), url, "fixture").await?;
        let result = client
            .call_tool(CallToolRequestParams::new("whoami"))
            .await?;
        assert_eq!(result.is_error, Some(true));
        assert!(result.structured_content.is_none());
        let [block] = result.content.as_slice() else {
            anyhow::bail!("Expected one content block");
        };
        let text = &block.as_text().context("Missing error text")?.text;
        let content: Value = serde_json::from_str(text)?;
        validate("Error", &content)?;
        assert_eq!(content, error);
        client.cancel().await?;
        Ok(())
    }
    .await;
    task.abort();
    result
}

pub(super) fn mcp_initialize(service: &TestService) -> reqwest::RequestBuilder {
    service
        .request(Method::POST, MCP)
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"},
            },
        }))
}

pub(super) async fn unauthorized(response: reqwest::Response) -> Result<()> {
    let error = json_response(response, StatusCode::UNAUTHORIZED, "Error").await?;
    assert_eq!(error["error"]["code"], "unauthorized");
    Ok(())
}

fn signed_token(secret: &[u8], expiry: i64) -> Result<String> {
    let signed = format!("pha_{}", URL_SAFE_NO_PAD.encode(expiry.to_string()));
    let mut mac = Hmac::<Sha256>::new_from_slice(secret)?;
    mac.update(signed.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("{signed}.{signature}"))
}
