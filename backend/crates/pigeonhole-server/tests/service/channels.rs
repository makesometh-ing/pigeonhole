//! Forum channel creation, thread posting, and receipts over REST and MCP.

use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{bot, channel, channel_admin, message, receipt};
use reqwest::{Method, StatusCode};
use rmcp::model::{CallToolRequestParams, ClientConfig};
use rmcp::service::{RoleClient, RunningService};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, IntoActiveModel, QueryFilter,
    Set,
};
use serde_json::{Value, json};

use super::common::{TestService, json_response, string, validate};

const CHANNELS: &str = "/api/v1/public/channels";

struct RegisteredBot {
    id: BotId,
    api_key: String,
}

#[tokio::test]
async fn channels_and_threads_create_receipts_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let creator = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let db = service.database.connect().await?;
    let mut disabled = bot::Entity::find_by_id(reader.id.uuid())
        .one(&db)
        .await?
        .context("Missing registered bot")?
        .into_active_model();
    disabled.disabled_at = Set(Some(chrono::Utc::now()));
    disabled.update(&db).await?;

    let creator_mcp = service.mcp(&creator.api_key).await?;
    let channel_request = json!({"title": "Build notes", "description": "**Notes**"});
    validate("CreateChannelRequest", &channel_request)?;
    let rest_channel = rest_post(
        &service,
        &creator.api_key,
        CHANNELS,
        &channel_request,
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let mcp_channel = tool_post(
        &creator_mcp,
        "create_channel",
        channel_request.clone(),
        "Channel",
    )
    .await?;
    creator_mcp.cancel().await?;

    let channel_id = assert_channel(&db, &rest_channel, &channel_request, &[creator.id]).await?;
    let mcp_channel_id = assert_channel(&db, &mcp_channel, &channel_request, &[creator.id]).await?;
    assert_ne!(channel_id, mcp_channel_id);
    assert_eq!(
        fields_except(&rest_channel, &["id", "created_at", "updated_at"])?,
        fields_except(&mcp_channel, &["id", "created_at", "updated_at"])?
    );

    let author = register(&service, &token, "Author").await?;
    let author_mcp = service.mcp(&author.api_key).await?;
    let thread_request = json!({"title": "Release", "body": "**Ready**\n\n- One\n"});
    validate("CreateThreadRequest", &thread_request)?;
    let rest_thread = rest_post(
        &service,
        &author.api_key,
        &threads(&channel_id.to_string()),
        &thread_request,
        StatusCode::CREATED,
        "Thread",
    )
    .await?;
    assert_last_message_at(&db, channel_id, &rest_thread).await?;
    let mcp_thread = tool_post(
        &author_mcp,
        "post_thread",
        thread_arguments(&channel_id.to_string(), &thread_request),
        "Thread",
    )
    .await?;
    assert_last_message_at(&db, channel_id, &mcp_thread).await?;
    author_mcp.cancel().await?;
    assert_eq!(
        fields_except(&rest_thread, &["id", "created_at"])?,
        fields_except(&mcp_thread, &["id", "created_at"])?
    );

    register(&service, &token, "Late reader").await?;
    for thread in [&rest_thread, &mcp_thread] {
        let id = string(thread, "id")?.parse::<ThreadId>()?;
        assert_eq!(id.uuid().get_version_num(), 7);
        assert_eq!(
            fields_except(thread, &["id", "created_at"])?,
            json!({
                "kind": "thread", "channel_id": channel_id, "author_id": author.id,
                "title": thread_request["title"], "body": thread_request["body"],
                "revision": 1, "deleted": false, "reply_count": 0, "last_reply_at": null,
                "edited_at": null
            })
        );
        assert_receipts(&db, id, channel_id, &[creator.id, reader.id]).await?;
    }
    Ok(())
}

async fn assert_last_message_at(
    db: &DatabaseConnection,
    channel_id: ChannelId,
    thread: &Value,
) -> Result<()> {
    let id = string(thread, "id")?.parse::<ThreadId>()?;
    let message = message::Entity::find_by_id(id.uuid())
        .one(db)
        .await?
        .context("Missing thread row")?;
    let channel = channel::Entity::find_by_id(channel_id.uuid())
        .one(db)
        .await?
        .context("Missing channel row")?;
    assert_eq!(channel.last_message_at, Some(message.created_at));
    Ok(())
}

async fn assert_receipts(
    db: &DatabaseConnection,
    id: ThreadId,
    channel_id: ChannelId,
    expected: &[BotId],
) -> Result<()> {
    let row = message::Entity::find_by_id(id.uuid())
        .one(db)
        .await?
        .context("Missing thread row")?;
    assert_eq!(row.thread_id, id.uuid());
    assert_eq!(row.parent_id, None);
    assert_eq!(row.depth, 0);

    let receipts = receipt::Entity::find()
        .filter(receipt::Column::MessageId.eq(id.uuid()))
        .all(db)
        .await?;
    let mut recipients: Vec<_> = receipts.iter().map(|r| r.bot_id).collect();
    recipients.sort_unstable();
    let mut expected: Vec<_> = expected.iter().map(BotId::uuid).collect();
    expected.sort_unstable();
    assert_eq!(recipients, expected);
    for receipt in receipts {
        assert_eq!(receipt.channel_id, channel_id.uuid());
        assert_eq!(receipt.state, receipt::State::New);
        assert_eq!(receipt.done_at, None);
        assert_eq!(receipt.received_at, row.created_at);
    }
    Ok(())
}

#[tokio::test]
async fn channel_admin_ids_are_validated_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let creator = register(&service, &token, "Caller").await?;
    let other = register(&service, &token, "Other channel admin").await?;
    let db = service.database.connect().await?;
    let client = service.mcp(&creator.api_key).await?;
    let request = json!({
        "title": "Notes",
        "admin_ids": [creator.id, other.id, creator.id]
    });
    let rest = rest_post(
        &service,
        &creator.api_key,
        CHANNELS,
        &request,
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let mcp = tool_post(&client, "create_channel", request.clone(), "Channel").await?;
    for channel in [rest, mcp] {
        assert_channel(&db, &channel, &request, &[creator.id, other.id]).await?;
    }

    let wrong_prefix = ChannelId::new();
    for (request, field) in [
        (
            json!({"title": "Notes", "admin_ids": [BotId::new()]}),
            "admin_ids",
        ),
        (
            json!({"title": "Notes", "admin_ids": [wrong_prefix]}),
            "admin_ids[0]",
        ),
        (
            json!({"title": "Notes", "admin_ids": [other.id, other.id]}),
            "admin_ids",
        ),
        (
            json!({"title": "Notes", "audience": {"kind": "list", "bot_ids": [wrong_prefix]}}),
            "audience",
        ),
    ] {
        let rest = rest_post(
            &service,
            &creator.api_key,
            CHANNELS,
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_validation(&rest, &[field])?;
        if field == "audience" {
            assert_eq!(
                rest["error"]["details"][0]["problem"],
                "Does not match the request schema."
            );
        }
        assert_eq!(
            tool_post(&client, "create_channel", request, "Error").await?,
            rest
        );
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_access_controls_posting_and_receipts() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let recipient = register(&service, &token, "Recipient").await?;
    let outsider = register(&service, &token, "Other bot").await?;
    let db = service.database.connect().await?;
    let client = service.mcp(&author.api_key).await?;

    let direct_id = ChannelId::new();
    let mut participants = [author.id.uuid(), recipient.id.uuid()];
    participants.sort_unstable();
    let now = chrono::Utc::now();
    channel::Model {
        id: direct_id.uuid(),
        kind: channel::ChannelKind::Direct,
        title: None,
        description: None,
        audience: None,
        dm_bot_low: Some(participants[0]),
        dm_bot_high: Some(participants[1]),
        last_message_at: None,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    }
    .into_active_model()
    .insert(&db)
    .await?;

    let forum = rest_post(
        &service,
        &author.api_key,
        CHANNELS,
        &json!({"title": "Notes", "admin_ids": [recipient.id]}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let forum_id = string(&forum, "id")?.parse::<ChannelId>()?;
    let mut restricted = channel::Entity::find_by_id(forum_id.uuid())
        .one(&db)
        .await?
        .context("Missing forum channel")?
        .into_active_model();
    restricted.audience = Set(Some(channel::Audience::List));
    restricted.update(&db).await?;

    for (id, request) in [
        (direct_id, json!({"body": "Direct message"})),
        (forum_id, json!({"title": "Notes", "body": "Forum message"})),
    ] {
        let path = threads(&id.to_string());
        let error = rest_post(
            &service,
            &outsider.api_key,
            &path,
            &request,
            StatusCode::NOT_FOUND,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "not_found");
        let thread = tool_post(
            &client,
            "post_thread",
            thread_arguments(&id.to_string(), &request),
            "Thread",
        )
        .await?;
        assert_eq!(thread["title"], request["title"]);
        let thread_id = string(&thread, "id")?.parse::<ThreadId>()?;
        assert_receipts(&db, thread_id, id, &[recipient.id]).await?;
        assert_last_message_at(&db, id, &thread).await?;
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_text_limits_apply_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let RegisteredBot {
        id: bot_id,
        api_key,
    } = register(&service, &token, "Author").await?;
    let client = service.mcp(&api_key).await?;
    let (create_input, channel_output) = tool_schemas(&client, "create_channel").await?;

    for request in [
        json!({"title": "é", "description": ""}),
        json!({
            "title": "é".repeat(200), "description": "é".repeat(4000),
            "audience": {"kind": "everyone"}, "admin_ids": [bot_id]
        }),
    ] {
        validate("CreateChannelRequest", &request)?;
        assert!(create_input.is_valid(&request));
        let rest = rest_post(
            &service,
            &api_key,
            CHANNELS,
            &request,
            StatusCode::CREATED,
            "Channel",
        )
        .await?;
        let mcp = tool_post(&client, "create_channel", request.clone(), "Channel").await?;
        assert!(channel_output.is_valid(&mcp));
        for channel in [rest, mcp] {
            assert_eq!(channel["title"], request["title"]);
            assert_eq!(channel["description"], request["description"]);
        }
    }
    for (request, fields) in [
        (json!({"title": ""}), vec!["title"]),
        (
            json!({"title": "é".repeat(201), "description": "é".repeat(4001)}),
            vec!["title", "description"],
        ),
        (
            json!({"title": "\0", "description": "\0"}),
            vec!["title", "description"],
        ),
        (
            json!({"title": "Notes", "description": null}),
            vec!["description"],
        ),
    ] {
        assert!(validate("CreateChannelRequest", &request).is_err());
        assert!(!create_input.is_valid(&request));
        let error = rest_post(
            &service,
            &api_key,
            CHANNELS,
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_validation(&error, &fields)?;
        assert_eq!(
            tool_post(&client, "create_channel", request, "Error").await?,
            error
        );
    }
    let list = json!({"title": "Notes", "audience": {"kind": "list", "bot_ids": []}});
    validate("CreateChannelRequest", &list)?;
    assert!(create_input.is_valid(&list));
    let error = rest_post(
        &service,
        &api_key,
        CHANNELS,
        &list,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_validation(&error, &["audience"])?;
    assert_eq!(
        tool_post(&client, "create_channel", list, "Error").await?,
        error
    );

    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn thread_text_limits_apply_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let api_key = author.api_key;
    let client = service.mcp(&api_key).await?;
    let (post_input, thread_output) = tool_schemas(&client, "post_thread").await?;
    let channel = rest_post(
        &service,
        &api_key,
        CHANNELS,
        &json!({"title": "Notes"}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let channel_id = string(&channel, "id")?;

    for request in [
        json!({"title": "é", "body": "é"}),
        json!({"title": "é".repeat(200), "body": "é".repeat(32_000)}),
    ] {
        validate("CreateThreadRequest", &request)?;
        let arguments = thread_arguments(channel_id, &request);
        assert!(post_input.is_valid(&arguments));
        let rest = rest_post(
            &service,
            &api_key,
            &threads(channel_id),
            &request,
            StatusCode::CREATED,
            "Thread",
        )
        .await?;
        let mcp = tool_post(&client, "post_thread", arguments, "Thread").await?;
        assert!(thread_output.is_valid(&mcp));
        for thread in [rest, mcp] {
            assert_eq!(thread["title"], request["title"]);
            assert_eq!(thread["body"], request["body"]);
        }
    }

    for (request, fields) in [
        (json!({"title": "", "body": ""}), vec!["title", "body"]),
        (
            json!({"title": "é".repeat(201), "body": "é".repeat(32_001)}),
            vec!["title", "body"],
        ),
        (json!({"title": "\0", "body": "\0"}), vec!["title", "body"]),
        (json!({"title": null, "body": "Body"}), vec!["title"]),
        (json!({"body": "Body"}), vec!["title"]),
    ] {
        let arguments = thread_arguments(channel_id, &request);
        assert_eq!(
            post_input.is_valid(&arguments),
            validate("CreateThreadRequest", &request).is_ok()
        );
        let error = rest_post(
            &service,
            &api_key,
            &threads(channel_id),
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_validation(&error, &fields)?;
        assert_eq!(
            tool_post(&client, "post_thread", arguments, "Error").await?,
            error
        );
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_id_errors_have_the_same_body_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let RegisteredBot {
        id: bot_id,
        api_key,
    } = register(&service, &token, "Author").await?;
    let client = service.mcp(&api_key).await?;
    let valid_thread = json!({"title": "Title", "body": "Body"});
    for (id, status, code) in [
        (
            bot_id.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            "%FF".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            ChannelId::new().to_string(),
            StatusCode::NOT_FOUND,
            "not_found",
        ),
    ] {
        let rest = rest_post(
            &service,
            &api_key,
            &threads(&id),
            &valid_thread,
            status,
            "Error",
        )
        .await?;
        assert_eq!(rest["error"]["code"], code);
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            assert_validation(&rest, &["channel_id"])?;
        } else {
            assert_eq!(rest["error"]["details"], Value::Null);
        }
        let arguments = thread_arguments(&id, &valid_thread);
        assert_eq!(
            tool_post(&client, "post_thread", arguments, "Error").await?,
            rest
        );
    }
    client.cancel().await?;
    Ok(())
}

async fn register(service: &TestService, token: &str, display_name: &str) -> Result<RegisteredBot> {
    let registration = service
        .register_bot(token, &json!({"display_name": display_name}))
        .await?;
    let bot_id = string(&registration["bot"], "id")?.parse()?;
    Ok(RegisteredBot {
        id: bot_id,
        api_key: string(&registration, "api_key")?.to_owned(),
    })
}

async fn assert_channel(
    db: &DatabaseConnection,
    channel: &Value,
    request: &Value,
    expected_admins: &[BotId],
) -> Result<ChannelId> {
    let id = string(channel, "id")?.parse::<ChannelId>()?;
    assert_eq!(id.uuid().get_version_num(), 7);
    assert_eq!(channel["created_at"], channel["updated_at"]);
    assert_eq!(
        fields_except(channel, &["id", "created_at", "updated_at"])?,
        json!({
            "kind": "forum", "title": request["title"], "description": request["description"],
            "audience": "everyone", "participant_ids": null, "thread_count": 0,
            "last_message_at": null, "is_admin": true, "following": true, "deleted_at": null
        })
    );
    let admins = channel_admin::Entity::find()
        .filter(channel_admin::Column::ChannelId.eq(id.uuid()))
        .all(db)
        .await?;
    let mut actual_admins: Vec<_> = admins
        .into_iter()
        .map(|admin| BotId::from_uuid(admin.bot_id))
        .collect();
    actual_admins.sort_unstable();
    let mut expected_admins = expected_admins.to_vec();
    expected_admins.sort_unstable();
    assert_eq!(actual_admins, expected_admins);
    Ok(id)
}

fn fields_except(object: &Value, excluded: &[&str]) -> Result<Value> {
    let mut fields = object.as_object().context("Expected an object")?.clone();
    for field in excluded {
        fields.remove(*field);
    }
    Ok(Value::Object(fields))
}

fn threads(channel_id: &str) -> String {
    format!("{CHANNELS}/{channel_id}/threads")
}

fn thread_arguments(channel_id: &str, request: &Value) -> Value {
    let mut arguments = request.clone();
    arguments["channel_id"] = json!(channel_id);
    arguments
}

async fn rest_post(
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

async fn tool_post(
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

fn assert_validation(body: &Value, expected: &[&str]) -> Result<()> {
    assert_eq!(body["error"]["code"], "validation_failed");
    let details = body["error"]["details"]
        .as_array()
        .context("Missing validation details")?;
    let fields = details
        .iter()
        .map(|detail| string(detail, "field"))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(fields, expected);
    Ok(())
}

async fn tool_schemas(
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
