//! Reply posting and message reads over REST and MCP.

#[path = "replies/pagination.rs"]
mod pagination;
use anyhow::{Context, Result};
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId, ReplyId, ThreadId};
use pigeonhole_entity::{channel, connection, message, receipt};
use reqwest::{Method, StatusCode};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use sea_orm::sea_query::LockType;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    DbBackend, EntityTrait, QueryFilter, QuerySelect, Set, Statement, TransactionTrait,
};
use serde_json::{Value, json};

use super::common::{
    DMS, RegisteredBot, TestService, connect, json_response, register, rest_post, string,
    tool_post, tool_schemas, validate, wait_for_blocked_request,
};

const CHANNELS: &str = "/api/v1/public/channels";
const THREADS: &str = "/api/v1/public/threads";
const REPLIES: &str = "/api/v1/public/replies";
const INBOX: &str = "/api/v1/public/inbox";
const MARKS: &str = "/api/v1/public/inbox/marks";

type McpClient = RunningService<RoleClient, ClientConfig>;

async fn forum(service: &TestService, bot: &RegisteredBot) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        CHANNELS,
        &json!({"title": "Development"}),
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

async fn thread(service: &TestService, bot: &RegisteredBot, channel_id: &str) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("{CHANNELS}/{channel_id}/threads"),
        &json!({"title": "Review", "body": "Ready for review."}),
        StatusCode::CREATED,
        "Thread",
    )
    .await
}

async fn reply(
    service: &TestService,
    bot: &RegisteredBot,
    thread_id: &str,
    body: &Value,
) -> Result<Value> {
    validate("CreateReplyRequest", body)?;
    rest_post(
        service,
        &bot.api_key,
        &format!("{THREADS}/{thread_id}/replies"),
        body,
        StatusCode::CREATED,
        "Reply",
    )
    .await
}

async fn get(
    service: &TestService,
    bot: &RegisteredBot,
    path: &str,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    let response = service
        .request(Method::GET, path)
        .bearer_auth(&bot.api_key)
        .send()
        .await?;
    json_response(response, status, schema).await
}

async fn assert_recipients(
    db: &DatabaseConnection,
    reply: &Value,
    expected: &[BotId],
) -> Result<()> {
    let id: ReplyId = string(reply, "id")?.parse()?;
    let channel_id: ChannelId = string(reply, "channel_id")?.parse()?;
    let rows = receipt::Entity::find()
        .filter(receipt::Column::MessageId.eq(id.uuid()))
        .all(db)
        .await?;
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        assert_eq!(row.channel_id, channel_id.uuid());
        assert_eq!(row.state, receipt::State::New);
        assert!(row.done_at.is_none());
        ids.push(BotId::from_uuid(row.bot_id));
    }
    ids.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(ids, expected);
    Ok(())
}

async fn assert_inbox_replies(
    service: &TestService,
    reader: &RegisteredBot,
    expected: &[&Value],
) -> Result<()> {
    let rest = get(service, reader, INBOX, StatusCode::OK, "InboxPage").await?;
    let mcp = service.mcp(&reader.api_key).await?;
    let inbox = tool_post(&mcp, "list_inbox", json!({}), "InboxPage").await?;
    assert_eq!(inbox, rest);
    let replies: Vec<_> = inbox["data"]
        .as_array()
        .context("Missing inbox data")?
        .iter()
        .filter(|item| item["message"]["kind"] == "reply")
        .map(|item| {
            assert_eq!(item["state"], "new");
            &item["message"]
        })
        .collect();
    assert_eq!(replies, expected);
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn nested_replies_update_thread_and_channel_and_create_receipts() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let second = register(&service, &token, "Second").await?;
    let forum = forum(&service, &first).await?;
    let third = register(&service, &token, "Third").await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &first, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let mcp = service.mcp(&first.api_key).await?;
    let db = service.database.connect().await?;

    let first_reply = reply(&service, &second, thread_id, &json!({"body": "One"})).await?;
    assert_eq!(first_reply["parent_id"], thread_id);
    assert_eq!(first_reply["body"], "One");
    assert_eq!(first_reply["author_id"], json!(second.id));
    assert_eq!(first_reply["thread_id"], thread_id);
    assert_eq!(first_reply["channel_id"], channel_id);
    assert_eq!(first_reply["depth"], 1);
    assert_eq!(first_reply["revision"], 1);
    assert_recipients(&db, &first_reply, &[first.id, third.id]).await?;
    assert_eq!(
        tool_post(
            &mcp,
            "get_reply",
            json!({"reply_id": first_reply["id"]}),
            "Reply"
        )
        .await?,
        first_reply
    );

    let arguments = json!({"thread_id": thread_id, "parent_id": first_reply["id"], "body": "Two"});
    let (input, output) = tool_schemas(&mcp, "post_reply").await?;
    assert!(input.is_valid(&arguments));
    assert!(input.is_valid(&json!({"thread_id": thread_id, "body": "At the root"})));
    assert!(!input.is_valid(&json!({"thread_id": thread_id, "parent_id": null, "body": "Two"})));
    assert!(
        !input.is_valid(&json!({"thread_id": thread_id, "parent_id": channel_id, "body": "Two"}))
    );
    let second_reply = tool_post(&mcp, "post_reply", arguments, "Reply").await?;
    assert!(output.is_valid(&second_reply));
    assert_eq!(second_reply["parent_id"], first_reply["id"]);
    assert_eq!(second_reply["depth"], 2);
    assert_eq!(second_reply["body"], "Two");
    assert_recipients(&db, &second_reply, &[second.id, third.id]).await?;
    let path = format!("{REPLIES}/{}", string(&second_reply, "id")?);
    assert_eq!(
        get(&service, &first, &path, StatusCode::OK, "Reply").await?,
        second_reply
    );

    let third_reply = reply(
        &service,
        &second,
        thread_id,
        &json!({"body": "Three", "parent_id": second_reply["id"]}),
    )
    .await?;
    assert_eq!(third_reply["parent_id"], second_reply["id"]);
    assert_eq!(third_reply["depth"], 3);
    assert_recipients(&db, &third_reply, &[first.id, third.id]).await?;
    assert_inbox_replies(
        &service,
        &third,
        &[&first_reply, &second_reply, &third_reply],
    )
    .await?;

    let thread = get(
        &service,
        &first,
        &format!("{THREADS}/{thread_id}"),
        StatusCode::OK,
        "Thread",
    )
    .await?;
    assert_eq!(thread["reply_count"], 3);
    assert_eq!(thread["last_reply_at"], third_reply["created_at"]);
    assert_eq!(
        tool_post(
            &mcp,
            "get_thread",
            json!({"thread_id": thread_id}),
            "Thread"
        )
        .await?,
        thread
    );
    let path = format!("{CHANNELS}/{channel_id}");
    let got = get(&service, &second, &path, StatusCode::OK, "Channel").await?;
    assert_eq!(got["thread_count"], 1);
    assert_eq!(got["last_message_at"], third_reply["created_at"]);
    assert_eq!(got["is_admin"], false);
    let page = get(&service, &second, CHANNELS, StatusCode::OK, "ChannelPage").await?;
    assert_eq!(page["data"], json!([got]));
    let admin_view = get(&service, &first, &path, StatusCode::OK, "Channel").await?;
    assert_eq!(admin_view["is_admin"], true);
    assert_eq!(admin_view["thread_count"], 1);
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn reply_parent_and_depth_limits_apply_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let second = register(&service, &token, "Second").await?;
    let mcp = service.mcp(&first.api_key).await?;
    let forum = forum(&service, &first).await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &first, channel_id).await?;
    let other = thread(&service, &first, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let other_reply = reply(
        &service,
        &first,
        string(&other, "id")?,
        &json!({"body": "Other thread"}),
    )
    .await?;
    let replies = format!("{THREADS}/{thread_id}/replies");
    let mut parent_id = thread_id.to_owned();
    for depth in 1..=64 {
        let author = if depth % 2 == 0 { &first } else { &second };
        let child = reply(
            &service,
            author,
            thread_id,
            &json!({"parent_id": parent_id, "body": "Nested reply"}),
        )
        .await?;
        assert_eq!(child["parent_id"], parent_id);
        assert_eq!(child["depth"], depth);
        parent_id = string(&child, "id")?.to_owned();
    }

    let wrong_message_kind = thread_id.replacen("thread_", "reply_", 1);
    for (request, field) in [
        (
            json!({"parent_id": parent_id, "body": "Too deep"}),
            "parent_id",
        ),
        (
            json!({"parent_id": other["id"], "body": "Wrong thread"}),
            "parent_id",
        ),
        (
            json!({"parent_id": other_reply["id"], "body": "Wrong thread"}),
            "parent_id",
        ),
        (
            json!({"parent_id": wrong_message_kind, "body": "Wrong message kind"}),
            "parent_id",
        ),
        (
            json!({"parent_id": channel_id, "body": "Wrong prefix"}),
            "parent_id",
        ),
        (
            json!({"parent_id": null, "body": "Null parent"}),
            "parent_id",
        ),
        (json!({"body": ""}), "body"),
        (json!({"body": "a\0b"}), "body"),
    ] {
        let error = rest_post(
            &service,
            &first.api_key,
            &replies,
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(error["error"]["details"][0]["field"], field);
        let mut arguments = request;
        arguments["thread_id"] = json!(thread_id);
        assert_eq!(
            tool_post(&mcp, "post_reply", arguments, "Error").await?,
            error
        );
    }
    let updated = get(
        &service,
        &first,
        &format!("{THREADS}/{thread_id}"),
        StatusCode::OK,
        "Thread",
    )
    .await?;
    let last = get(
        &service,
        &first,
        &format!("{REPLIES}/{parent_id}"),
        StatusCode::OK,
        "Reply",
    )
    .await?;
    assert_eq!(updated["reply_count"], 64);
    assert_eq!(updated["last_reply_at"], last["created_at"]);
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn direct_channel_replies_require_a_connection_and_stay_private() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let second = register(&service, &token, "Second").await?;
    let other = register(&service, &token, "Other").await?;
    let mcp = service.mcp(&second.api_key).await?;
    let request = json!({"bot_id": first.id});
    validate("OpenDmRequest", &request)?;
    let (input, output) = tool_schemas(&mcp, "open_dm").await?;
    assert!(input.is_valid(&request));

    let disconnected = rest_post(
        &service,
        &second.api_key,
        DMS,
        &request,
        StatusCode::FORBIDDEN,
        "Error",
    )
    .await?;
    assert_eq!(disconnected["error"]["code"], "not_connected");
    assert_eq!(
        tool_post(&mcp, "open_dm", request.clone(), "Error").await?,
        disconnected
    );
    connect(&service, &token, first.id, second.id).await?;
    let direct = tool_post(&mcp, "open_dm", request.clone(), "Channel").await?;
    assert!(output.is_valid(&direct));
    assert_eq!(direct["thread_count"], 0);
    assert_eq!(direct["last_message_at"], Value::Null);
    let channel_id = string(&direct, "id")?;
    let root = thread(&service, &first, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let dm_reply = reply(&service, &second, thread_id, &json!({"body": "DM reply"})).await?;
    let reply_id = string(&dm_reply, "id")?;
    let db = service.database.connect().await?;
    assert_recipients(&db, &dm_reply, &[first.id]).await?;

    let rest = rest_post(
        &service,
        &second.api_key,
        DMS,
        &request,
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(rest["thread_count"], 1);
    assert_eq!(rest["last_message_at"], dm_reply["created_at"]);
    assert_eq!(tool_post(&mcp, "open_dm", request, "Channel").await?, rest);
    assert_private(&service, &other, channel_id, thread_id, reply_id).await?;
    let replies_path = format!("{THREADS}/{thread_id}/replies");

    let [low, high] = if first.id.uuid() < second.id.uuid() {
        [first.id, second.id]
    } else {
        [second.id, first.id]
    };
    connection::Entity::delete_by_id((low.uuid(), high.uuid()))
        .exec(&db)
        .await?;
    let blocked = rest_post(
        &service,
        &second.api_key,
        &replies_path,
        &json!({"body": "After disconnect"}),
        StatusCode::FORBIDDEN,
        "Error",
    )
    .await?;
    assert_eq!(blocked, disconnected);
    assert_eq!(
        tool_post(
            &mcp,
            "post_reply",
            json!({"thread_id": thread_id, "body": "After disconnect"}),
            "Error"
        )
        .await?,
        blocked
    );
    assert_dm_history(&service, &second, &mcp, thread_id, &dm_reply).await?;
    mcp.cancel().await?;
    Ok(())
}

async fn assert_dm_history(
    service: &TestService,
    reader: &RegisteredBot,
    mcp: &McpClient,
    thread_id: &str,
    reply: &Value,
) -> Result<()> {
    let thread_path = format!("{THREADS}/{thread_id}");
    let thread = get(service, reader, &thread_path, StatusCode::OK, "Thread").await?;
    assert_eq!(thread["reply_count"], 1);
    assert_eq!(thread["last_reply_at"], reply["created_at"]);
    let arguments = json!({"thread_id": thread_id});
    assert_eq!(
        tool_post(mcp, "get_thread", arguments.clone(), "Thread").await?,
        thread
    );
    let path = format!("{thread_path}/replies");
    let replies = get(service, reader, &path, StatusCode::OK, "ReplyPage").await?;
    assert_eq!(replies["data"], json!([reply]));
    assert_eq!(
        tool_post(mcp, "list_replies", arguments, "ReplyPage").await?,
        replies
    );
    Ok(())
}

async fn assert_private(
    service: &TestService,
    other: &RegisteredBot,
    channel_id: &str,
    thread_id: &str,
    reply_id: &str,
) -> Result<()> {
    let outsider = service.mcp(&other.api_key).await?;
    let empty = get(service, other, CHANNELS, StatusCode::OK, "ChannelPage").await?;
    assert_eq!(empty, json!({"data": [], "next_cursor": null}));
    assert_eq!(
        tool_post(&outsider, "list_channels", json!({}), "ChannelPage").await?,
        empty
    );

    let thread_path = format!("{THREADS}/{thread_id}");
    let reply_path = format!("{REPLIES}/{reply_id}");
    let replies_path = format!("{thread_path}/replies");
    for (path, tool, arguments) in [
        (
            format!("{CHANNELS}/{channel_id}/threads"),
            "list_threads",
            json!({"channel_id": channel_id}),
        ),
        (thread_path, "get_thread", json!({"thread_id": thread_id})),
        (
            replies_path,
            "list_replies",
            json!({"thread_id": thread_id}),
        ),
        (reply_path, "get_reply", json!({"reply_id": reply_id})),
    ] {
        let error = get(service, other, &path, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");
        assert_eq!(tool_post(&outsider, tool, arguments, "Error").await?, error);
    }

    outsider.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn deleted_thread_reads_return_not_found_and_reply_tombstones_keep_children() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let mcp = service.mcp(&author.api_key).await?;
    let forum = forum(&service, &author).await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let other = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let parent = reply(&service, &author, thread_id, &json!({"body": "Parent"})).await?;
    let parent_id = string(&parent, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"parent_id": parent_id, "body": "Child"}),
    )
    .await?;
    let child_id = string(&child, "id")?;
    let db = service.database.connect().await?;
    message::ActiveModel {
        id: Set(parent_id.parse::<ReplyId>()?.uuid()),
        deleted_at: Set(Some(Utc::now())),
        ..Default::default()
    }
    .update(&db)
    .await?;
    assert_tombstone(&service, &author, &mcp, thread_id, parent_id, &child).await?;
    let replies_path = format!("{THREADS}/{thread_id}/replies");

    message::Entity::update_many()
        .set(message::ActiveModel {
            deleted_at: Set(Some(Utc::now())),
            ..Default::default()
        })
        .filter(message::Column::ThreadId.eq(thread_id.parse::<ThreadId>()?.uuid()))
        .exec(&db)
        .await?;
    let listing = get(
        &service,
        &author,
        &format!("{CHANNELS}/{channel_id}/threads"),
        StatusCode::OK,
        "ThreadPage",
    )
    .await?;
    assert_eq!(listing["data"], json!([other]));
    let channel = get(
        &service,
        &author,
        &format!("{CHANNELS}/{channel_id}"),
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(channel["thread_count"], 1);
    for (path, tool, arguments) in [
        (
            format!("{THREADS}/{thread_id}"),
            "get_thread",
            json!({"thread_id": thread_id}),
        ),
        (
            replies_path,
            "list_replies",
            json!({"thread_id": thread_id}),
        ),
        (
            format!("{REPLIES}/{child_id}"),
            "get_reply",
            json!({"reply_id": child_id}),
        ),
    ] {
        let error = get(&service, &author, &path, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");
        assert_eq!(tool_post(&mcp, tool, arguments, "Error").await?, error);
    }
    mcp.cancel().await?;
    Ok(())
}

async fn assert_tombstone(
    service: &TestService,
    author: &RegisteredBot,
    mcp: &McpClient,
    thread_id: &str,
    parent_id: &str,
    child: &Value,
) -> Result<()> {
    let replies_path = format!("{THREADS}/{thread_id}/replies");
    let request = json!({"parent_id": parent_id, "body": "Reply to a deleted parent"});
    let error = rest_post(
        service,
        &author.api_key,
        &replies_path,
        &request,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["code"], "validation_failed");
    assert_eq!(error["error"]["details"][0]["field"], "parent_id");
    let mut arguments = request;
    arguments["thread_id"] = json!(thread_id);
    assert_eq!(
        tool_post(mcp, "post_reply", arguments, "Error").await?,
        error
    );

    let path = format!("{REPLIES}/{parent_id}");
    let tombstone = get(service, author, &path, StatusCode::OK, "Reply").await?;
    assert_eq!(tombstone["deleted"], true);
    assert_eq!(tombstone["body"], Value::Null);
    assert_eq!(child["parent_id"], parent_id);
    assert_eq!(child["depth"], 2);
    assert_eq!(
        tool_post(mcp, "get_reply", json!({"reply_id": parent_id}), "Reply").await?,
        tombstone
    );
    let page = get(service, author, &replies_path, StatusCode::OK, "ReplyPage").await?;
    assert_eq!(page["data"], json!([tombstone, child]));
    assert_eq!(
        tool_post(
            mcp,
            "list_replies",
            json!({"thread_id": thread_id}),
            "ReplyPage"
        )
        .await?,
        page
    );
    Ok(())
}

#[tokio::test]
async fn message_reads_and_reply_posts_validate_id_prefixes() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let mcp = service.mcp(&author.api_key).await?;
    let channel_id = ChannelId::new();
    let reply_id = ReplyId::new();
    let thread_id = ThreadId::new();
    for (path, tool, arguments, field) in [
        (
            format!("{CHANNELS}/{thread_id}/threads"),
            "list_threads",
            json!({"channel_id": thread_id}),
            "channel_id",
        ),
        (
            format!("{THREADS}/{reply_id}"),
            "get_thread",
            json!({"thread_id": reply_id}),
            "thread_id",
        ),
        (
            format!("{THREADS}/{reply_id}/replies"),
            "list_replies",
            json!({"thread_id": reply_id}),
            "thread_id",
        ),
        (
            format!("{REPLIES}/{thread_id}"),
            "get_reply",
            json!({"reply_id": thread_id}),
            "reply_id",
        ),
        (
            format!("{THREADS}/{thread_id}/replies?parent_id={channel_id}"),
            "list_replies",
            json!({"thread_id": thread_id, "parent_id": channel_id}),
            "parent_id",
        ),
        (
            format!("{CHANNELS}?kind=unknown"),
            "list_channels",
            json!({"kind": "unknown"}),
            "kind",
        ),
    ] {
        let error = get(
            &service,
            &author,
            &path,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(error["error"]["details"][0]["field"], field);
        assert_eq!(tool_post(&mcp, tool, arguments, "Error").await?, error);
    }
    let error = rest_post(
        &service,
        &author.api_key,
        &format!("{THREADS}/{reply_id}/replies"),
        &json!({"body": "Reply"}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["details"][0]["field"], "thread_id");
    assert_eq!(
        tool_post(
            &mcp,
            "post_reply",
            json!({"thread_id": reply_id, "body": "Reply"}),
            "Error"
        )
        .await?,
        error
    );
    let open_error = rest_post(
        &service,
        &author.api_key,
        DMS,
        &json!({"bot_id": channel_id}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(open_error["error"]["details"][0]["field"], "bot_id");
    assert_eq!(
        tool_post(&mcp, "open_dm", json!({"bot_id": channel_id}), "Error").await?,
        open_error
    );
    mcp.cancel().await?;
    Ok(())
}

async fn backend_pid(transaction: &DatabaseTransaction) -> Result<i32> {
    Ok(transaction
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await?
        .context("Missing Postgres backend pid")?
        .try_get("", "pid")?)
}

#[tokio::test]
async fn reply_rechecks_thread_and_channel_after_waiting_for_channel_lock() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let db = service.database.connect().await?;
    for delete_channel in [false, true] {
        let forum = forum(&service, &author).await?;
        let channel_id = string(&forum, "id")?;
        let root = thread(&service, &author, channel_id).await?;
        let thread_id = string(&root, "id")?;
        let delete = db.begin().await?;
        let id = channel_id.parse::<ChannelId>()?.uuid();
        channel::Entity::find_by_id(id)
            .lock(LockType::NoKeyUpdate)
            .one(&delete)
            .await?
            .context("Missing channel")?;
        if delete_channel {
            channel::ActiveModel {
                id: Set(id),
                deleted_at: Set(Some(Utc::now())),
                ..Default::default()
            }
            .update(&delete)
            .await?;
        } else {
            message::ActiveModel {
                id: Set(thread_id.parse::<ThreadId>()?.uuid()),
                deleted_at: Set(Some(Utc::now())),
                ..Default::default()
            }
            .update(&delete)
            .await?;
        }
        let blocker = backend_pid(&delete).await?;
        let path = format!("{THREADS}/{thread_id}/replies");
        let request = json!({"body": "While the thread is deleted"});
        let (error, ()) = tokio::try_join!(
            rest_post(
                &service,
                &author.api_key,
                &path,
                &request,
                StatusCode::NOT_FOUND,
                "Error",
            ),
            async {
                wait_for_blocked_request(&db, blocker).await?;
                delete.commit().await?;
                Ok(())
            }
        )?;
        assert_eq!(error["error"]["code"], "not_found");
        assert_eq!(error["error"]["message"], "Thread not found.");
        if !delete_channel {
            let channel = get(
                &service,
                &author,
                &format!("{CHANNELS}/{channel_id}"),
                StatusCode::OK,
                "Channel",
            )
            .await?;
            assert_eq!(channel["thread_count"], 0);
            assert_eq!(channel["last_message_at"], root["created_at"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn concurrent_replies_and_a_mark_keep_thread_and_receipt_state() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let reader = register(&service, &token, "Reader").await?;
    let forum = forum(&service, &author).await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let first_body = json!({"body": "First"});
    let second_body = json!({"body": "Second"});
    let mark = json!({"messages": [{"message_id": thread_id, "revision": 1}]});
    let db = service.database.connect().await?;
    let lock = db.begin().await?;
    message::Entity::find_by_id(thread_id.parse::<ThreadId>()?.uuid())
        .lock(LockType::Share)
        .one(&lock)
        .await?
        .context("Missing thread")?;
    let blocker = backend_pid(&lock).await?;
    let (first, (mark, second, ())) =
        tokio::try_join!(reply(&service, &author, thread_id, &first_body), async {
            wait_for_blocked_request(&db, blocker).await?;
            tokio::try_join!(
                rest_post(
                    &service,
                    &reader.api_key,
                    MARKS,
                    &mark,
                    StatusCode::OK,
                    "MarkResponse",
                ),
                reply(&service, &reader, thread_id, &second_body),
                async {
                    lock.commit().await?;
                    Ok(())
                },
            )
        },)?;
    let updated = get(
        &service,
        &reader,
        &format!("{THREADS}/{thread_id}"),
        StatusCode::OK,
        "Thread",
    )
    .await?;
    let channel = get(
        &service,
        &reader,
        &format!("{CHANNELS}/{channel_id}"),
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(updated["reply_count"], 2);
    assert_eq!(updated["last_reply_at"], second["created_at"]);
    assert_eq!(channel["last_message_at"], second["created_at"]);
    assert_eq!(updated["revision"], 1);
    assert_eq!(mark["results"][0]["outcome"], "updated");
    assert_eq!(mark["results"][0]["state"], "done");
    assert_recipients(&db, &first, &[reader.id]).await?;
    assert_recipients(&db, &second, &[author.id]).await?;
    Ok(())
}
