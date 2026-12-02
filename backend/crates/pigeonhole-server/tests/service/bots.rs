//! HTTP tests for bot profiles, API keys, and lists of bots and connections.

use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::bot;
use reqwest::{Method, StatusCode, header::CACHE_CONTROL};
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use sea_orm::{EntityTrait, QuerySelect, TransactionTrait};
use serde_json::{Value, json};

use super::auth::{mcp_initialize, unauthorized};
use super::common::{
    BOTS, ME, TestService, backend_pid, connect, json_response, register, rest_post, string,
    tool_post, tool_schemas, validate, wait_for_blocked_requests,
};

const PUBLIC_BOTS: &str = "/api/v1/public/bots";
const CONNECTIONS: &str = "/api/v1/public/connections";
const CHANNELS: &str = "/api/v1/public/channels";

#[tokio::test]
async fn operator_updates_disables_and_reenables_a_bot() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "First bot").await?;
    let peer = register(&service, &token, "Second bot").await?;
    let bot_path = format!("{BOTS}/{}", bot.id);
    let before = get(&service, &token, &bot_path, "AdminBot").await?;
    connect(&service, &token, bot.id, peer.id).await?;

    let client = service.mcp(&bot.api_key).await?;
    let channel = tool_post(
        &client,
        "create_channel",
        json!({"title": "News"}),
        "Channel",
    )
    .await?;
    let channel_id = string(&channel, "id")?;
    let paths = format!("{CHANNELS}/{channel_id}/threads");
    let own_thread = rest_post(
        &service,
        &bot.api_key,
        &paths,
        &json!({"title": "First thread", "body": "News"}),
        StatusCode::CREATED,
        "Thread",
    )
    .await?;
    let received = rest_post(
        &service,
        &peer.api_key,
        &paths,
        &json!({"title": "Second thread", "body": "More news"}),
        StatusCode::CREATED,
        "Thread",
    )
    .await?;

    let changes =
        json!({"display_name": "Renamed bot", "description": "Test description", "disabled": true});
    let disabled = update(&service, &token, &bot_path, &changes).await?;
    assert_eq!(disabled["id"], json!(bot.id));
    assert_eq!(disabled["display_name"], changes["display_name"]);
    assert_eq!(disabled["description"], changes["description"]);
    assert_eq!(disabled["connections"], json!([peer.id]));
    assert_eq!(disabled["created_at"], before["created_at"]);
    assert_eq!(disabled["key_created_at"], before["key_created_at"]);
    assert_eq!(disabled["disabled_at"], disabled["updated_at"]);
    let disabled_at = string(&disabled, "disabled_at")?;
    assert_eq!(disabled_at.len(), 24);
    assert!(disabled_at.ends_with('Z'));
    assert_eq!(
        get(&service, &token, &bot_path, "AdminBot").await?,
        disabled
    );
    assert_key_rejected(&service, &bot.api_key).await?;
    assert_whoami_unauthorized(&client).await;

    let still_disabled = update(&service, &token, &bot_path, &json!({"disabled": true})).await?;
    assert_eq!(still_disabled["disabled_at"], disabled["disabled_at"]);
    let bot_page = get(&service, &peer.api_key, PUBLIC_BOTS, "BotPage").await?;
    let peer_connections = get(&service, &peer.api_key, CONNECTIONS, "BotPage").await?;
    assert_eq!(ids(&bot_page)?, vec![bot.id, peer.id]);
    assert_eq!(ids(&peer_connections)?, vec![bot.id]);
    let peer_path = format!("{BOTS}/{}/connections", peer.id);
    let admin_connections = get(&service, &token, &peer_path, "BotPage").await?;
    assert_eq!(admin_connections, peer_connections);
    let admin_page = get(&service, &token, BOTS, "AdminBotPage").await?;
    assert_eq!(admin_page["data"][0], still_disabled);

    let enabled = update(
        &service,
        &token,
        &bot_path,
        &json!({"description": null, "disabled": false}),
    )
    .await?;
    assert_eq!(enabled["disabled_at"], Value::Null);
    assert_eq!(enabled["description"], Value::Null);
    assert_eq!(enabled["connections"], disabled["connections"]);
    let caller = get(&service, &bot.api_key, ME, "Bot").await?;
    assert_eq!(caller["display_name"], changes["display_name"]);
    assert_eq!(
        tool_post(&client, "whoami", json!({}), "Bot").await?,
        caller
    );
    let channel = get(
        &service,
        &bot.api_key,
        &format!("{CHANNELS}/{channel_id}"),
        "Channel",
    )
    .await?;
    assert_eq!(channel["is_admin"], true);
    assert_eq!(channel["thread_count"], 2);
    for (key, thread) in [(&bot.api_key, received), (&peer.api_key, own_thread)] {
        let inbox = get(&service, key, "/api/v1/public/inbox", "InboxPage").await?;
        assert_eq!(inbox["data"][0]["message"], thread);
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn rotating_a_key_revokes_the_old_key_and_returns_the_new_key_once() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Bot").await?;
    let peer = register(&service, &token, "Peer").await?;
    connect(&service, &token, bot.id, peer.id).await?;
    let bot_path = format!("{BOTS}/{}", bot.id);
    let before = get(&service, &token, &bot_path, "AdminBot").await?;
    let old_client = service.mcp(&bot.api_key).await?;

    let rotated = rotate(&service, &token, &bot_path).await?;
    let key = string(&rotated, "api_key")?;
    assert!(key != bot.api_key, "Rotation returned the previous API key");
    assert_eq!(rotated["bot"]["id"], before["id"]);
    assert_eq!(rotated["bot"]["connections"], before["connections"]);
    assert_eq!(rotated["bot"]["created_at"], before["created_at"]);
    assert!(string(&rotated["bot"], "key_created_at")? >= string(&before, "key_created_at")?);
    assert_key_rejected(&service, &bot.api_key).await?;
    assert_whoami_unauthorized(&old_client).await;
    old_client.cancel().await?;

    let caller = get(&service, key, ME, "Bot").await?;
    let client = service.mcp(key).await?;
    let whoami = tool_post(&client, "whoami", json!({}), "Bot").await?;
    assert_eq!(caller, whoami);
    let detail = get(&service, &token, &bot_path, "AdminBot").await?;
    assert_eq!(detail, rotated["bot"]);
    let admin_page = get(&service, &token, BOTS, "AdminBotPage").await?;
    assert_eq!(admin_page["data"][0], detail);
    let public_page = get(&service, key, PUBLIC_BOTS, "BotPage").await?;
    let connections = get(&service, &peer.api_key, CONNECTIONS, "BotPage").await?;
    assert_eq!(public_page["data"][0], caller);
    assert_eq!(connections["data"][0], caller);
    for body in [caller, whoami, detail, admin_page, public_page, connections] {
        assert!(
            !body.to_string().contains(key),
            "Response disclosed an API key"
        );
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_rotations_leave_one_active_api_key() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Bot").await?;
    let path = format!("{BOTS}/{}", bot.id);
    let db = service.database.connect().await?;
    let transaction = db.begin().await?;
    bot::Entity::find_by_id(bot.id.uuid())
        .lock_exclusive()
        .one(&transaction)
        .await?
        .context("Missing bot row")?;
    let blocker = backend_pid(&transaction).await?;
    let release = async {
        wait_for_blocked_requests(&db, blocker, 2).await?;
        transaction.commit().await?;
        Ok(())
    };
    let (first, second, ()) = tokio::try_join!(
        rotate(&service, &token, &path),
        rotate(&service, &token, &path),
        release,
    )?;
    assert_key_rejected(&service, &bot.api_key).await?;
    let mut active = 0;
    for rotation in [&first, &second] {
        let key = string(rotation, "api_key")?;
        let response = service
            .request(Method::GET, ME)
            .bearer_auth(key)
            .send()
            .await?;
        if response.status() == StatusCode::OK {
            active += 1;
            let caller = json_response(response, StatusCode::OK, "Bot").await?;
            assert_eq!(caller["id"], json!(bot.id));
            assert_eq!(
                get(&service, &token, &path, "AdminBot").await?,
                rotation["bot"]
            );
        } else {
            unauthorized(response).await?;
        }
    }
    assert_eq!(active, 1);
    Ok(())
}

#[tokio::test]
async fn bot_management_validates_ids_and_patch_fields() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Bot").await?;
    let path = format!("{BOTS}/{}", bot.id);
    let wrong_prefix = ChannelId::new();
    let unknown = BotId::new();
    for (id, status, code) in [
        (
            wrong_prefix.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            "invalid".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (unknown.to_string(), StatusCode::NOT_FOUND, "not_found"),
    ] {
        for (method, suffix) in [
            (Method::GET, ""),
            (Method::PATCH, ""),
            (Method::POST, "/keys"),
            (Method::GET, "/connections"),
        ] {
            let mut request = service
                .request(method.clone(), &format!("{BOTS}/{id}{suffix}"))
                .bearer_auth(&token);
            if method == Method::PATCH {
                request = request.json(&json!({"disabled": false}));
            }
            let error = json_response(request.send().await?, status, "Error").await?;
            assert_eq!(error["error"]["code"], code);
            if status == StatusCode::UNPROCESSABLE_ENTITY {
                assert_eq!(error["error"]["details"][0]["field"], "bot_id");
            }
        }
    }

    let unknown_connections = format!("{BOTS}/{unknown}/connections");
    for (field, value) in [("limit", "0"), ("cursor", "bad cursor")] {
        let response = service
            .request(Method::GET, &unknown_connections)
            .bearer_auth(&token)
            .query(&[(field, value)])
            .send()
            .await?;
        let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(error["error"]["details"][0]["field"], field);
    }

    let original = get(&service, &token, &path, "AdminBot").await?;
    for (body, fields) in [
        (json!({}), vec!["body"]),
        (
            json!({"display_name": "", "description": "é".repeat(1001), "disabled": true}),
            vec!["display_name", "description"],
        ),
        (
            json!({"display_name": "🎉".repeat(81)}),
            vec!["display_name"],
        ),
        (json!({"display_name": "Bot\0"}), vec!["display_name"]),
        (json!({"description": "Description\0"}), vec!["description"]),
        (json!({"display_name": null}), vec!["display_name"]),
        (json!({"disabled": null}), vec!["disabled"]),
    ] {
        let response = service
            .request(Method::PATCH, &path)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await?;
        let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        let details = error["error"]["details"]
            .as_array()
            .context("Missing field errors")?;
        let reported = details
            .iter()
            .map(|detail| string(detail, "field"))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(reported, fields);
    }
    assert_eq!(get(&service, &token, &path, "AdminBot").await?, original);
    let limits = json!({"display_name": "🎉".repeat(80), "description": "é".repeat(1000)});
    let updated = update(&service, &token, &path, &limits).await?;
    assert_eq!(updated["display_name"], limits["display_name"]);
    assert_eq!(updated["description"], limits["description"]);
    Ok(())
}

#[tokio::test]
async fn every_bot_list_paginates_with_limit_one_and_the_default() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let caller = register(&service, &token, "Caller").await?;
    let client = service.mcp(&caller.api_key).await?;
    let admin_path = format!("{BOTS}/{}/connections", caller.id);
    let lists = bot_lists(&token, &caller.api_key, &admin_path);
    let mut peers = Vec::new();

    for (limit, peer_count, page_size) in [(Some(1), 2, 1), (None, 51, 50)] {
        while peers.len() < peer_count {
            peers.push(add_peer(&service, &token, caller.id).await?);
        }
        let args = limit.map_or_else(|| json!({}), |limit| json!({"limit": limit}));
        let mut first_pages = Vec::new();
        for list in &lists {
            let page = list.read(&service, &client, &args).await?;
            assert_eq!(ids(&page)?.len(), page_size);
            assert!(page["next_cursor"].is_string());
            first_pages.push(page);
        }
        peers.push(add_peer(&service, &token, caller.id).await?);

        for (list, first) in lists.iter().zip(first_pages) {
            let expected = if [PUBLIC_BOTS, BOTS].contains(&list.path) {
                std::iter::once(caller.id)
                    .chain(peers.iter().copied())
                    .collect::<Vec<_>>()
            } else {
                peers.clone()
            };
            let observed = list
                .walk(&service, &client, &args, first, expected.len())
                .await?;
            assert_eq!(observed, expected, "{}", list.path);
            let first = list.read(&service, &client, &args).await?;
            let observed = list
                .walk(&service, &client, &args, first, expected.len())
                .await?;
            assert_eq!(observed, expected, "{}", list.path);
        }
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn bot_list_tools_match_rest_and_declare_their_schemas() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let caller = register(&service, &token, "Caller").await?;
    let client = service.mcp(&caller.api_key).await?;
    let admin_path = format!("{BOTS}/{}/connections", caller.id);

    for list in bot_lists(&token, &caller.api_key, &admin_path) {
        let default = list.read(&service, &client, &json!({})).await?;
        if let Some(tool) = list.tool {
            let (input, output) = tool_schemas(&client, tool).await?;
            assert!(input.is_valid(&json!({})));
            assert!(input.is_valid(&json!({"limit": 200, "cursor": "abcd_123-"})));
            assert!(!input.is_valid(&json!({"limit": 0})));
            assert!(!input.is_valid(&json!({"limit": 201})));
            assert!(!input.is_valid(&json!({"limit": "1"})));
            assert!(!input.is_valid(&json!({"cursor": "bad cursor"})));
            assert!(!input.is_valid(&json!({"other": true})));
            assert!(output.is_valid(&default));
            assert_eq!(
                tool_post(
                    &client,
                    tool,
                    json!({"limit": null, "cursor": null}),
                    "BotPage"
                )
                .await?,
                default
            );
        }
        for (field, value) in [
            ("limit", json!(0)),
            ("limit", json!(201)),
            ("limit", json!(1.5)),
            ("cursor", json!("bad cursor")),
            ("cursor", json!("abcd")),
        ] {
            let args = json!({field: value});
            let response = service
                .request(Method::GET, list.path)
                .bearer_auth(list.key)
                .query(&args)
                .send()
                .await?;
            let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
            assert_eq!(error["error"]["code"], "validation_failed");
            assert_eq!(error["error"]["details"][0]["field"], field);
            if let Some(tool) = list.tool {
                assert_eq!(tool_post(&client, tool, args, "Error").await?, error);
            }
        }
    }
    client.cancel().await?;
    Ok(())
}

struct BotList<'a> {
    path: &'a str,
    key: &'a str,
    schema: &'static str,
    tool: Option<&'static str>,
}

impl BotList<'_> {
    async fn read(
        &self,
        service: &TestService,
        client: &RunningService<RoleClient, ClientConfig>,
        args: &Value,
    ) -> Result<Value> {
        let response = service
            .request(Method::GET, self.path)
            .bearer_auth(self.key)
            .query(args)
            .send()
            .await?;
        let page = json_response(response, StatusCode::OK, self.schema).await?;
        if let Some(tool) = self.tool {
            assert_eq!(
                tool_post(client, tool, args.clone(), self.schema).await?,
                page
            );
        }
        Ok(page)
    }

    async fn walk(
        &self,
        service: &TestService,
        client: &RunningService<RoleClient, ClientConfig>,
        args: &Value,
        mut page: Value,
        expected: usize,
    ) -> Result<Vec<BotId>> {
        let mut seen = Vec::with_capacity(expected);
        loop {
            seen.extend(ids(&page)?);
            let Some(cursor) = page["next_cursor"].as_str() else {
                return Ok(seen);
            };
            assert!(seen.len() < expected, "Too many rows from {}", self.path);
            let mut args = args.clone();
            args["cursor"] = json!(cursor);
            page = self.read(service, client, &args).await?;
            assert!(!ids(&page)?.is_empty(), "Empty page from {}", self.path);
        }
    }
}

fn bot_lists<'a>(token: &'a str, key: &'a str, admin_connections: &'a str) -> [BotList<'a>; 4] {
    [
        BotList {
            path: PUBLIC_BOTS,
            key,
            schema: "BotPage",
            tool: Some("list_bots"),
        },
        BotList {
            path: CONNECTIONS,
            key,
            schema: "BotPage",
            tool: Some("list_connections"),
        },
        BotList {
            path: BOTS,
            key: token,
            schema: "AdminBotPage",
            tool: None,
        },
        BotList {
            path: admin_connections,
            key: token,
            schema: "BotPage",
            tool: None,
        },
    ]
}

async fn add_peer(service: &TestService, token: &str, caller: BotId) -> Result<BotId> {
    let peer = register(service, token, "Peer").await?;
    connect(service, token, caller, peer.id).await?;
    Ok(peer.id)
}

async fn get(service: &TestService, key: &str, path: &str, schema: &str) -> Result<Value> {
    let response = service
        .request(Method::GET, path)
        .bearer_auth(key)
        .send()
        .await?;
    json_response(response, StatusCode::OK, schema).await
}

async fn update(service: &TestService, token: &str, path: &str, body: &Value) -> Result<Value> {
    validate("AdminUpdateBotRequest", body)?;
    let response = service
        .request(Method::PATCH, path)
        .bearer_auth(token)
        .json(body)
        .send()
        .await?;
    json_response(response, StatusCode::OK, "AdminBot").await
}

async fn rotate(service: &TestService, token: &str, bot_path: &str) -> Result<Value> {
    let response = service
        .request(Method::POST, &format!("{bot_path}/keys"))
        .bearer_auth(token)
        .send()
        .await?;
    assert_eq!(
        response
            .headers()
            .get(CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
    json_response(response, StatusCode::CREATED, "BotKeyResponse").await
}

async fn assert_key_rejected(service: &TestService, key: &str) -> Result<()> {
    unauthorized(
        service
            .request(Method::GET, ME)
            .bearer_auth(key)
            .send()
            .await?,
    )
    .await?;
    unauthorized(mcp_initialize(service).bearer_auth(key).send().await?).await
}

async fn assert_whoami_unauthorized(client: &RunningService<RoleClient, ClientConfig>) {
    let error = client
        .call_tool(CallToolRequestParams::new("whoami"))
        .await
        .expect_err("Expected whoami to reject the API key");
    assert!(
        error.is_authorization_required(),
        "Expected HTTP 401: {error}"
    );
    assert_eq!(error.auth_challenge(), Some("Bearer"));
}

fn ids(page: &Value) -> Result<Vec<BotId>> {
    page["data"]
        .as_array()
        .context("Missing page data")?
        .iter()
        .map(|bot| Ok(string(bot, "id")?.parse()?))
        .collect()
}
