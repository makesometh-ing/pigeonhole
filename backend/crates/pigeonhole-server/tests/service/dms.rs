use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{channel, connection, inbox_item};
use reqwest::{Method, StatusCode};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseConnection, EntityTrait, IntoActiveModel,
    PaginatorTrait, QueryFilter, QuerySelect, TransactionTrait,
};
use serde_json::{Value, json};

use super::common::{
    BOTS, DMS, RegisteredBot, TestService, backend_pid, connect, connection_path, json_response,
    register, rest_post, string, tool_post, tool_schemas, validate, wait_for_blocked_request,
    wait_for_blocked_requests,
};

#[tokio::test]
async fn connection_is_symmetric_and_idempotent() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First bot").await?;
    let second = register(&service, &token, "Second bot").await?;
    let db = service.database.connect().await?;

    let response = service
        .request(Method::PUT, &connection_path(first.id, second.id))
        .bearer_auth(&first.api_key)
        .send()
        .await?;
    json_response(response, StatusCode::UNAUTHORIZED, "Error").await?;
    assert_eq!(connection::Entity::find().count(&db).await?, 0);

    connect(&service, &token, first.id, second.id).await?;
    for (bot, peer) in [(&first, &second), (&second, &first)] {
        let admin = service
            .request(Method::GET, &format!("{BOTS}/{}/connections", bot.id))
            .bearer_auth(&token)
            .send()
            .await?;
        let public = service
            .request(Method::GET, "/api/v1/public/connections")
            .bearer_auth(&bot.api_key)
            .send()
            .await?;
        let page = json_response(admin, StatusCode::OK, "BotPage").await?;
        assert_eq!(
            page,
            json_response(public, StatusCode::OK, "BotPage").await?
        );
        assert_eq!(
            page["data"]
                .as_array()
                .context("Missing connected bots")?
                .len(),
            1
        );
        assert_eq!(page["data"][0]["id"], json!(peer.id));
        assert_eq!(page["next_cursor"], Value::Null);
    }
    connect(&service, &token, second.id, first.id).await?;
    let connections = connection::Entity::find().all(&db).await?;
    let [connection] = connections.as_slice() else {
        anyhow::bail!("Expected one connection");
    };
    assert_eq!(
        [connection.bot_low, connection.bot_high],
        ordered_ids(first.id, second.id).map(|id| id.uuid())
    );

    let unknown = BotId::new();
    for (first, second, status, code) in [
        (first.id, unknown, StatusCode::NOT_FOUND, "not_found"),
        (unknown, second.id, StatusCode::NOT_FOUND, "not_found"),
        (
            first.id,
            first.id,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
    ] {
        let response = service
            .request(Method::PUT, &connection_path(first, second))
            .bearer_auth(&token)
            .send()
            .await?;
        let body = json_response(response, status, "Error").await?;
        assert_eq!(body["error"]["code"], code);
    }
    assert_eq!(connection::Entity::find().count(&db).await?, 1);
    Ok(())
}

#[tokio::test]
async fn connection_path_requires_two_bot_ids() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot_id = BotId::new();
    let channel_id = ChannelId::new();
    for (path, field) in [
        (
            format!("{BOTS}/{channel_id}/connections/{bot_id}"),
            "bot_id",
        ),
        (
            format!("{BOTS}/{bot_id}/connections/{channel_id}"),
            "other_bot_id",
        ),
        (format!("{BOTS}/%FF/connections/{bot_id}"), "bot_id"),
        (format!("{BOTS}/{bot_id}/connections/%FF"), "other_bot_id"),
    ] {
        for method in [Method::PUT, Method::DELETE] {
            let response = service
                .request(method, &path)
                .bearer_auth(&token)
                .send()
                .await?;
            let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
            assert_eq!(error["error"]["code"], "validation_failed");
            assert_eq!(error["error"]["details"][0]["field"], field);
        }
    }
    Ok(())
}

#[tokio::test]
async fn send_dm_reuses_the_direct_channel_and_adds_messages_to_inboxes() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First bot").await?;
    let second = register(&service, &token, "Second bot").await?;
    let third = register(&service, &token, "Third bot").await?;
    connect(&service, &token, first.id, second.id).await?;
    let db = service.database.connect().await?;
    let first_client = service.mcp(&first.api_key).await?;
    let second_client = service.mcp(&second.api_key).await?;
    let (input, output) = tool_schemas(&first_client, "send_dm").await?;

    let first_body = json!({"body": "**First DM**"});
    let first_args = json!({"bot_id": second.id, "body": first_body["body"]});
    validate("OpenDmRequest", &json!({"bot_id": second.id}))?;
    validate("CreateThreadRequest", &first_body)?;
    assert!(input.is_valid(&first_args));
    let first_thread = tool_post(&first_client, "send_dm", first_args, "Thread").await?;
    assert!(output.is_valid(&first_thread));
    assert_eq!(first_thread["title"], Value::Null);
    assert_eq!(first_thread["body"], first_body["body"]);
    assert_eq!(first_thread["author_id"], json!(first.id));
    let channel_id: ChannelId = string(&first_thread, "channel_id")?.parse()?;

    let second_body = json!({"title": "Subject", "body": "**Second DM**"});
    let second_args =
        json!({"bot_id": first.id, "title": second_body["title"], "body": second_body["body"]});
    validate("CreateThreadRequest", &second_body)?;
    assert!(input.is_valid(&second_args));
    let second_thread = tool_post(&second_client, "send_dm", second_args, "Thread").await?;
    assert!(output.is_valid(&second_thread));
    assert_ne!(first_thread["id"], second_thread["id"]);
    assert_eq!(second_thread["channel_id"], first_thread["channel_id"]);
    assert_eq!(second_thread["author_id"], json!(second.id));
    assert_eq!(second_thread["title"], second_body["title"]);
    assert_eq!(second_thread["body"], second_body["body"]);
    assert_eq!(channel::Entity::find().count(&db).await?, 1);
    assert_inbox_item(&db, &first_thread, channel_id, second.id).await?;
    assert_inbox_item(&db, &second_thread, channel_id, first.id).await?;

    let existing = open(&service, &second, first.id, StatusCode::OK).await?;
    assert_channel(&existing, first.id, second.id);
    assert_eq!(existing["id"], json!(channel_id));
    assert_eq!(existing["thread_count"], 2);
    assert_eq!(existing["last_message_at"], second_thread["created_at"]);
    for participant in [&first, &second] {
        let response = service
            .request(Method::GET, &channel_path(channel_id))
            .bearer_auth(&participant.api_key)
            .send()
            .await?;
        assert_eq!(
            json_response(response, StatusCode::OK, "Channel").await?,
            existing
        );
    }
    let response = service
        .request(Method::GET, &channel_path(channel_id))
        .bearer_auth(&third.api_key)
        .send()
        .await?;
    let read_error = json_response(response, StatusCode::NOT_FOUND, "Error").await?;
    assert_eq!(read_error["error"]["code"], "not_found");
    let post_error = rest_post(
        &service,
        &third.api_key,
        &threads_path(channel_id),
        &first_body,
        StatusCode::NOT_FOUND,
        "Error",
    )
    .await?;
    assert_eq!(post_error, read_error);

    first_client.cancel().await?;
    second_client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn get_channel_matches_rest_for_forum_and_direct_channels() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First bot").await?;
    let second = register(&service, &token, "Second bot").await?;
    let forum = rest_post(
        &service,
        &first.api_key,
        "/api/v1/public/channels",
        &json!({"title": "Build notes", "description": "Current work"}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let forum_id: ChannelId = string(&forum, "id")?.parse()?;
    let response = service
        .request(Method::GET, &channel_path(forum_id))
        .bearer_auth(&second.api_key)
        .send()
        .await?;
    let unconnected = json_response(response, StatusCode::OK, "Channel").await?;
    connect(&service, &token, first.id, second.id).await?;
    let direct = open(&service, &first, second.id, StatusCode::CREATED).await?;
    let first_client = service.mcp(&first.api_key).await?;
    let second_client = service.mcp(&second.api_key).await?;
    let (input, output) = tool_schemas(&first_client, "get_channel").await?;

    for (caller, client) in [(&first, &first_client), (&second, &second_client)] {
        for original in [&forum, &direct] {
            let id: ChannelId = string(original, "id")?.parse()?;
            let response = service
                .request(Method::GET, &channel_path(id))
                .bearer_auth(&caller.api_key)
                .send()
                .await?;
            let rest = json_response(response, StatusCode::OK, "Channel").await?;
            let mut expected = original.clone();
            expected["is_admin"] = json!(original["kind"] == "forum" && caller.id == first.id);
            assert_eq!(rest, expected);
            if id == forum_id && caller.id == second.id {
                assert_eq!(rest, unconnected);
            }
            let arguments = json!({"channel_id": id});
            assert!(input.is_valid(&arguments));
            let tool = tool_post(client, "get_channel", arguments, "Channel").await?;
            assert!(output.is_valid(&tool));
            assert_eq!(tool, rest);
        }
    }

    let response = service
        .request(
            Method::GET,
            &format!("/api/v1/public/channels/{}", first.id),
        )
        .bearer_auth(&first.api_key)
        .send()
        .await?;
    let rest = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
    assert_eq!(rest["error"]["code"], "validation_failed");
    assert_eq!(rest["error"]["details"][0]["field"], "channel_id");
    let arguments = json!({"channel_id": first.id});
    assert!(!input.is_valid(&arguments));
    assert_eq!(
        tool_post(&first_client, "get_channel", arguments, "Error").await?,
        rest
    );

    first_client.cancel().await?;
    second_client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_opens_return_one_direct_channel() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First bot").await?;
    let db = service.database.connect().await?;
    for (display_name, expected) in [
        ("Second bot", StatusCode::OK),
        ("Third bot", StatusCode::CREATED),
    ] {
        let other = register(&service, &token, display_name).await?;
        connect(&service, &token, first.id, other.id).await?;
        let [low, high] = ordered_ids(first.id, other.id);
        let transaction = db.begin().await?;
        let fixture_id = ChannelId::new();
        let now = chrono::Utc::now();
        channel::Model {
            id: fixture_id.uuid(),
            kind: channel::ChannelKind::Direct,
            title: None,
            description: None,
            audience: None,
            dm_bot_low: Some(low.uuid()),
            dm_bot_high: Some(high.uuid()),
            last_message_at: None,
            created_at: now,
            updated_at: now,
            deleted_at: None,
        }
        .into_active_model()
        .insert(&transaction)
        .await?;
        let blocker = backend_pid(&transaction).await?;

        let (response, ()) = tokio::try_join!(open_request(&service, &first, other.id), async {
            wait_for_blocked_request(&db, blocker).await?;
            if expected == StatusCode::OK {
                transaction.commit().await?;
            } else {
                transaction.rollback().await?;
            }
            Ok(())
        })?;
        let opened = json_response(response, expected, "Channel").await?;
        assert_channel(&opened, first.id, other.id);
        if expected == StatusCode::OK {
            assert_eq!(opened["id"], json!(fixture_id));
        } else {
            assert_ne!(opened["id"], json!(fixture_id));
        }
        assert_eq!(opened["thread_count"], 0);
        assert_eq!(opened["last_message_at"], Value::Null);
        assert_eq!(
            open(&service, &other, first.id, StatusCode::OK).await?,
            opened
        );
    }
    assert_eq!(channel::Entity::find().count(&db).await?, 2);
    Ok(())
}

#[tokio::test]
async fn open_dm_creates_a_new_channel_when_the_operator_deletes_the_existing_channel() -> Result<()>
{
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First participant").await?;
    let second = register(&service, &token, "Second participant").await?;
    connect(&service, &token, first.id, second.id).await?;
    let existing = open(&service, &first, second.id, StatusCode::CREATED).await?;
    let id: ChannelId = string(&existing, "id")?.parse()?;
    let db = service.database.connect().await?;
    let held = db.begin().await?;
    channel::Entity::find_by_id(id.uuid())
        .lock_exclusive()
        .one(&held)
        .await?
        .context("Missing direct channel")?;
    let blocker = backend_pid(&held).await?;

    let path = format!("/api/v1/admin/channels/{id}");
    let delete = async {
        let response = service
            .request(Method::DELETE, &path)
            .bearer_auth(&token)
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.bytes().await?.is_empty());
        Ok::<(), anyhow::Error>(())
    };
    let ((), reopened) = tokio::try_join!(delete, async {
        // Queue the delete before the open tries to lock the existing channel.
        wait_for_blocked_request(&db, blocker).await?;
        let (reopened, ()) = tokio::try_join!(
            open(&service, &second, first.id, StatusCode::CREATED),
            async {
                wait_for_blocked_requests(&db, blocker, 2).await?;
                held.commit().await?;
                Ok(())
            }
        )?;
        Ok(reopened)
    })?;
    assert_channel(&reopened, first.id, second.id);
    assert_ne!(reopened["id"], existing["id"]);
    assert_eq!(
        open(&service, &first, second.id, StatusCode::OK).await?,
        reopened
    );
    Ok(())
}

#[tokio::test]
async fn open_dm_and_send_dm_return_the_same_validation_errors() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let caller = register(&service, &token, "Caller").await?;
    let other = register(&service, &token, "Other bot").await?;
    connect(&service, &token, caller.id, other.id).await?;
    let client = service.mcp(&caller.api_key).await?;
    for (request, status, code) in [
        (
            json!({"bot_id": ChannelId::new()}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"bot_id": other.id, "unknown": true}),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
        (
            json!({"bot_id": caller.id}),
            StatusCode::FORBIDDEN,
            "not_connected",
        ),
    ] {
        let rest = rest_post(&service, &caller.api_key, DMS, &request, status, "Error").await?;
        assert_eq!(rest["error"]["code"], code);
        let mut arguments = request;
        arguments["body"] = json!("DM body");
        assert_eq!(
            tool_post(&client, "send_dm", arguments, "Error").await?,
            rest
        );
    }
    let db = service.database.connect().await?;
    assert_eq!(channel::Entity::find().count(&db).await?, 0);
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn posting_a_dm_requires_a_connection() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First bot").await?;
    let second = register(&service, &token, "Second bot").await?;
    let db = service.database.connect().await?;
    let client = service.mcp(&first.api_key).await?;
    let response = open_request(&service, &first, second.id).await?;
    let error = json_response(response, StatusCode::FORBIDDEN, "Error").await?;
    assert_eq!(error["error"]["code"], "not_connected");
    let args = json!({"bot_id": second.id, "body": "DM body"});
    let tool_error = tool_post(&client, "send_dm", args.clone(), "Error").await?;
    assert_eq!(tool_error, error);
    assert_eq!(channel::Entity::find().count(&db).await?, 0);

    connect(&service, &token, first.id, second.id).await?;
    let direct = open(&service, &first, second.id, StatusCode::CREATED).await?;
    let channel_id: ChannelId = string(&direct, "id")?.parse()?;
    let body = json!({"body": "DM body"});
    let thread = rest_post(
        &service,
        &first.api_key,
        &threads_path(channel_id),
        &body,
        StatusCode::CREATED,
        "Thread",
    )
    .await?;
    assert_eq!(thread["title"], Value::Null);
    assert_eq!(thread["body"], body["body"]);
    assert_inbox_item(&db, &thread, channel_id, second.id).await?;

    let channel_lock = db.begin().await?;
    channel::Entity::find_by_id(channel_id.uuid())
        .lock_exclusive()
        .one(&channel_lock)
        .await?
        .context("Missing direct channel")?;
    let blocker = backend_pid(&channel_lock).await?;
    let path = threads_path(channel_id);
    let post = rest_post(
        &service,
        &first.api_key,
        &path,
        &body,
        StatusCode::FORBIDDEN,
        "Error",
    );
    let delete = async {
        wait_for_blocked_request(&db, blocker).await?;
        remove_connection(&service, &token, second.id, first.id).await?;
        channel_lock.commit().await?;
        Ok(())
    };
    let (blocked_post, ()) = tokio::try_join!(post, delete)?;
    assert_eq!(blocked_post, error);
    assert_eq!(tool_post(&client, "send_dm", args, "Error").await?, error);
    assert_eq!(connection::Entity::find().count(&db).await?, 0);
    remove_connection(&service, &token, first.id, second.id).await?;
    for participant in [&first, &second] {
        let response = service
            .request(Method::GET, &channel_path(channel_id))
            .bearer_auth(&participant.api_key)
            .send()
            .await?;
        let direct = json_response(response, StatusCode::OK, "Channel").await?;
        assert_eq!(direct["thread_count"], 1);
        let response = service
            .request(Method::GET, "/api/v1/public/connections")
            .bearer_auth(&participant.api_key)
            .send()
            .await?;
        let connections = json_response(response, StatusCode::OK, "BotPage").await?;
        assert_eq!(connections, json!({"data": [], "next_cursor": null}));
    }
    client.cancel().await?;
    Ok(())
}

async fn remove_connection(
    service: &TestService,
    token: &str,
    first: BotId,
    second: BotId,
) -> Result<()> {
    let response = service
        .request(Method::DELETE, &connection_path(first, second))
        .bearer_auth(token)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());
    Ok(())
}

async fn open(
    service: &TestService,
    caller: &RegisteredBot,
    other: BotId,
    status: StatusCode,
) -> Result<Value> {
    json_response(
        open_request(service, caller, other).await?,
        status,
        "Channel",
    )
    .await
}

async fn open_request(
    service: &TestService,
    caller: &RegisteredBot,
    other: BotId,
) -> Result<reqwest::Response> {
    Ok(service
        .request(Method::POST, DMS)
        .bearer_auth(&caller.api_key)
        .json(&json!({"bot_id": other}))
        .send()
        .await?)
}

fn assert_channel(channel: &Value, first: BotId, second: BotId) {
    assert_eq!(channel["kind"], "direct");
    assert_eq!(
        channel["participant_ids"],
        json!(ordered_ids(first, second))
    );
    assert_eq!(channel["title"], Value::Null);
    assert_eq!(channel["description"], Value::Null);
    assert_eq!(channel["audience"], Value::Null);
    assert_eq!(channel["is_admin"], false);
    assert_eq!(channel["following"], true);
}

async fn assert_inbox_item(
    db: &DatabaseConnection,
    thread: &Value,
    channel_id: ChannelId,
    recipient: BotId,
) -> Result<()> {
    let id: ThreadId = string(thread, "id")?.parse()?;
    let inbox_items = inbox_item::Entity::find()
        .filter(inbox_item::Column::MessageId.eq(id.uuid()))
        .all(db)
        .await?;
    let [inbox_item] = inbox_items.as_slice() else {
        anyhow::bail!("Expected one inbox item for {id}");
    };
    assert_eq!(inbox_item.bot_id, recipient.uuid());
    assert_eq!(inbox_item.channel_id, channel_id.uuid());
    assert_eq!(inbox_item.state, inbox_item::State::New);
    assert_eq!(inbox_item.done_at, None);
    let created_at = string(thread, "created_at")?
        .parse::<chrono::DateTime<chrono::Utc>>()
        .context("Invalid thread timestamp")?;
    assert_eq!(
        inbox_item.received_at.timestamp_millis(),
        created_at.timestamp_millis()
    );
    Ok(())
}

fn ordered_ids(first: BotId, second: BotId) -> [BotId; 2] {
    let mut ids = [first, second];
    ids.sort_unstable_by_key(BotId::uuid);
    ids
}

fn channel_path(channel: ChannelId) -> String {
    format!("/api/v1/public/channels/{channel}")
}

fn threads_path(channel: ChannelId) -> String {
    format!("{}/threads", channel_path(channel))
}
