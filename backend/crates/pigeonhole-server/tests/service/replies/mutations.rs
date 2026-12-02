use anyhow::{Context, Result};
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId, MessageId, ReplyId, ThreadId};
use pigeonhole_entity::{channel, inbox_item, message};
use reqwest::{Method, StatusCode};
use sea_orm::sea_query::LockType;
use sea_orm::{
    ActiveModelTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, QuerySelect, Set,
    TransactionTrait,
};
use serde_json::{Value, json};

use super::{CHANNELS, DMS, INBOX, MARKS, McpClient, REPLIES, THREADS, forum, get, reply, thread};
use crate::common::{
    RegisteredBot, TestService, backend_pid, connect, connection_path, json_response, register,
    rest_post, string, tool_post, tool_schemas, validate, wait_for_blocked_request,
};

const SUMMARY: &str = "/api/v1/public/inbox/summary";

async fn patch(
    service: &TestService,
    bot: &RegisteredBot,
    path: &str,
    body: &Value,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    let response = service
        .request(Method::PATCH, path)
        .bearer_auth(&bot.api_key)
        .json(body)
        .send()
        .await?;
    json_response(response, status, schema).await
}

async fn delete(service: &TestService, key: &str, path: &str) -> Result<()> {
    let response = service
        .request(Method::DELETE, path)
        .bearer_auth(key)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());
    Ok(())
}

async fn mark(
    service: &TestService,
    reader: &RegisteredBot,
    messages: &[&Value],
    outcome: &str,
    state: &str,
) -> Result<()> {
    let marks: Vec<_> = messages
        .iter()
        .map(|message| json!({"message_id": message["id"], "revision": message["revision"]}))
        .collect();
    let result = rest_post(
        service,
        &reader.api_key,
        MARKS,
        &json!({"messages": marks}),
        StatusCode::OK,
        "MarkResponse",
    )
    .await?;
    let expected: Vec<_> = messages
        .iter()
        .map(|message| json!({"message_id": message["id"], "outcome": outcome, "state": state}))
        .collect();
    assert_eq!(result["results"], json!(expected));
    Ok(())
}

#[tokio::test]
async fn edits_reset_all_inbox_items_and_marks_apply_to_the_polled_revision() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let done_reader = register(&service, &token, "Done reader").await?;
    let new_reader = register(&service, &token, "New reader").await?;
    let channel = forum(&service, &author).await?;
    let original_thread = thread(&service, &author, string(&channel, "id")?).await?;
    let thread_id = string(&original_thread, "id")?;
    let original_reply = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "First reply"}),
    )
    .await?;
    let reply_id = string(&original_reply, "id")?;
    let thread_path = format!("{THREADS}/{thread_id}");
    let reply_path = format!("{REPLIES}/{reply_id}");
    let polled = get(&service, &done_reader, INBOX, StatusCode::OK, "InboxPage").await?;
    let polled_thread = &polled["data"][0]["message"];
    let polled_reply = &polled["data"][1]["message"];
    assert_eq!(polled_thread["id"], thread_id);
    assert_eq!(polled_reply, &original_reply);
    mark(
        &service,
        &done_reader,
        &[polled_thread, polled_reply],
        "updated",
        "done",
    )
    .await?;
    let done_path = format!("{INBOX}?state=done");
    let done = get(
        &service,
        &done_reader,
        &done_path,
        StatusCode::OK,
        "InboxPage",
    )
    .await?;
    for inbox_item in done["data"].as_array().context("Missing inbox data")? {
        assert!(inbox_item["done_at"].is_string());
    }

    let request = json!({"title": "Revised title", "expected_revision": 1});
    validate("UpdateThreadRequest", &request)?;
    let titled = patch(
        &service,
        &author,
        &thread_path,
        &request,
        StatusCode::OK,
        "Thread",
    )
    .await?;
    assert_eq!(titled["title"], "Revised title");
    assert_eq!(titled["body"], original_thread["body"]);
    assert_eq!(titled["revision"], 2);
    let request = json!({"body": "Revised reply"});
    validate("UpdateReplyRequest", &request)?;
    let revised = patch(
        &service,
        &author,
        &reply_path,
        &request,
        StatusCode::OK,
        "Reply",
    )
    .await?;
    assert_eq!(revised["body"], "Revised reply");
    assert_eq!(revised["revision"], 2);

    let (edited_thread, edited_reply) =
        edit_with_tools(&service, &author, &titled, reply_id).await?;

    mark(
        &service,
        &done_reader,
        &[polled_thread, polled_reply],
        "stale",
        "new",
    )
    .await?;
    for reader in [&done_reader, &new_reader] {
        assert_reset_inbox_items(&service, reader, [&edited_thread, &edited_reply]).await?;
    }
    mark(
        &service,
        &done_reader,
        &[&edited_thread, &edited_reply],
        "updated",
        "done",
    )
    .await?;
    Ok(())
}

async fn assert_reset_inbox_items(
    service: &TestService,
    reader: &RegisteredBot,
    edited: [&Value; 2],
) -> Result<()> {
    let inbox = get(service, reader, INBOX, StatusCode::OK, "InboxPage").await?;
    let inbox_items = inbox["data"].as_array().context("Missing inbox data")?;
    assert_eq!(inbox_items.len(), edited.len());
    for (inbox_item, message) in inbox_items.iter().zip(edited) {
        assert_eq!(&inbox_item["message"], message);
        assert_eq!(inbox_item["state"], "new");
        assert_eq!(inbox_item["done_at"], Value::Null);
        assert!(message["edited_at"].is_string());
        assert_eq!(inbox_item["received_at"], message["edited_at"]);
    }
    assert_eq!(
        inbox_ids(service, reader, "done").await?,
        Vec::<String>::new()
    );
    Ok(())
}

async fn edit_with_tools(
    service: &TestService,
    author: &RegisteredBot,
    titled: &Value,
    reply_id: &str,
) -> Result<(Value, Value)> {
    let mcp = service.mcp(&author.api_key).await?;
    let thread_id = string(titled, "id")?;
    let thread_path = format!("{THREADS}/{thread_id}");
    let reply_path = format!("{REPLIES}/{reply_id}");
    let (input, output) = tool_schemas(&mcp, "edit_thread").await?;
    assert!(!input.is_valid(&json!({"thread_id": thread_id})));
    let revision_only = json!({"thread_id": thread_id, "expected_revision": 2});
    assert!(input.is_valid(&revision_only));
    let error = patch(
        service,
        author,
        &thread_path,
        &json!({"expected_revision": 2}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["code"], "validation_failed");
    assert_eq!(error["error"]["details"][0]["field"], "body");
    assert_eq!(
        tool_post(&mcp, "edit_thread", revision_only, "Error").await?,
        error
    );
    assert!(!input.is_valid(&json!({"thread_id": thread_id, "body": null})));
    assert!(input.is_valid(&json!({"thread_id": thread_id, "title": "Another title"})));
    let arguments =
        json!({"thread_id": thread_id, "body": "Edited thread", "expected_revision": 2});
    assert!(input.is_valid(&arguments));
    let edited_thread = tool_post(&mcp, "edit_thread", arguments, "Thread").await?;
    assert!(output.is_valid(&edited_thread));
    assert_eq!(edited_thread["revision"], 3);
    assert_eq!(edited_thread["body"], "Edited thread");
    assert_eq!(edited_thread["title"], titled["title"]);
    assert_eq!(edited_thread["reply_count"], 1);
    assert_eq!(
        get(service, author, &thread_path, StatusCode::OK, "Thread").await?,
        edited_thread
    );

    let (input, output) = tool_schemas(&mcp, "edit_reply").await?;
    let arguments = json!({"reply_id": reply_id, "body": "Edited reply", "expected_revision": 2});
    assert!(input.is_valid(&arguments));
    assert!(!input.is_valid(&json!({"reply_id": reply_id, "expected_revision": 2})));
    let edited_reply = tool_post(&mcp, "edit_reply", arguments, "Reply").await?;
    assert!(output.is_valid(&edited_reply));
    assert_eq!(edited_reply["revision"], 3);
    assert_eq!(edited_reply["body"], "Edited reply");
    assert_eq!(edited_reply["parent_id"], thread_id);
    assert_eq!(
        get(service, author, &reply_path, StatusCode::OK, "Reply").await?,
        edited_reply
    );

    mcp.cancel().await?;
    Ok((edited_thread, edited_reply))
}

#[tokio::test]
async fn message_writes_check_access_author_revision_and_id_prefix() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let participant = register(&service, &token, "Participant").await?;
    let outsider = register(&service, &token, "Outsider").await?;
    let channel = direct_channel(&service, &token, &author, &participant).await?;
    let root = thread(&service, &author, string(&channel, "id")?).await?;
    let thread_id = string(&root, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Direct reply"}),
    )
    .await?;
    let reply_id = string(&child, "id")?;
    let author_mcp = service.mcp(&author.api_key).await?;
    let participant_mcp = service.mcp(&participant.api_key).await?;
    let outsider_mcp = service.mcp(&outsider.api_key).await?;

    for (base, id, wrong_id, field, edit_tool, delete_tool) in [
        (
            THREADS,
            thread_id,
            reply_id,
            "thread_id",
            "edit_thread",
            "delete_thread",
        ),
        (
            REPLIES,
            reply_id,
            thread_id,
            "reply_id",
            "edit_reply",
            "delete_reply",
        ),
    ] {
        for (bot, mcp, target, status, code) in [
            (
                &participant,
                &participant_mcp,
                id,
                StatusCode::FORBIDDEN,
                "forbidden",
            ),
            (
                &outsider,
                &outsider_mcp,
                id,
                StatusCode::NOT_FOUND,
                "not_found",
            ),
            (
                &author,
                &author_mcp,
                wrong_id,
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
            ),
            (&author, &author_mcp, id, StatusCode::CONFLICT, "conflict"),
        ] {
            assert_write_error(
                &service,
                bot,
                mcp,
                &format!("{base}/{target}"),
                (field, target),
                (edit_tool, delete_tool),
                (status, code),
            )
            .await?;
        }
    }

    author_mcp.cancel().await?;
    participant_mcp.cancel().await?;
    outsider_mcp.cancel().await?;
    Ok(())
}

async fn direct_channel(
    service: &TestService,
    token: &str,
    author: &RegisteredBot,
    participant: &RegisteredBot,
) -> Result<Value> {
    connect(service, token, author.id, participant.id).await?;
    rest_post(
        service,
        &author.api_key,
        DMS,
        &json!({"bot_id": participant.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

#[tokio::test]
async fn forum_channel_admin_cannot_edit_or_delete_another_bots_messages() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let channel_admin = register(&service, &token, "Channel admin").await?;
    let channel = forum(&service, &channel_admin).await?;
    let root = thread(&service, &author, string(&channel, "id")?).await?;
    let thread_id = string(&root, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Forum reply"}),
    )
    .await?;
    let reply_id = string(&child, "id")?;
    let mcp = service.mcp(&channel_admin.api_key).await?;
    for (base, id, field, edit, delete) in [
        (
            THREADS,
            thread_id,
            "thread_id",
            "edit_thread",
            "delete_thread",
        ),
        (REPLIES, reply_id, "reply_id", "edit_reply", "delete_reply"),
    ] {
        assert_write_error(
            &service,
            &channel_admin,
            &mcp,
            &format!("{base}/{id}"),
            (field, id),
            (edit, delete),
            (StatusCode::FORBIDDEN, "forbidden"),
        )
        .await?;
    }
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn disconnected_dms_allow_deletes_and_reject_edits_without_resetting_inbox_items()
-> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let participant = register(&service, &token, "Participant").await?;
    let channel = direct_channel(&service, &token, &author, &participant).await?;
    let root = thread(&service, &author, string(&channel, "id")?).await?;
    let thread_id = string(&root, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Direct reply"}),
    )
    .await?;
    let reply_id = string(&child, "id")?;
    mark(&service, &participant, &[&root, &child], "updated", "done").await?;
    let done_path = format!("{INBOX}?state=done");
    let before = get(
        &service,
        &participant,
        &done_path,
        StatusCode::OK,
        "InboxPage",
    )
    .await?;
    let connection = connection_path(author.id, participant.id);
    delete(&service, &token, &connection).await?;
    let mcp = service.mcp(&author.api_key).await?;
    for (base, id, field, tool) in [
        (THREADS, thread_id, "thread_id", "edit_thread"),
        (REPLIES, reply_id, "reply_id", "edit_reply"),
    ] {
        let request = json!({"body": "Edited DM", "expected_revision": 1});
        let error = patch(
            &service,
            &author,
            &format!("{base}/{id}"),
            &request,
            StatusCode::FORBIDDEN,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "not_connected");
        let mut arguments = request;
        arguments[field] = json!(id);
        assert_eq!(tool_post(&mcp, tool, arguments, "Error").await?, error);
    }
    let after = get(
        &service,
        &participant,
        &done_path,
        StatusCode::OK,
        "InboxPage",
    )
    .await?;
    assert_eq!(after, before);
    assert_eq!(
        inbox_ids(&service, &participant, "new").await?,
        Vec::<String>::new()
    );

    delete(&service, &author.api_key, &format!("{REPLIES}/{reply_id}")).await?;
    assert_eq!(
        inbox_ids(&service, &participant, "done").await?,
        [thread_id]
    );
    delete_with_tool(&mcp, "delete_thread", json!({"thread_id": thread_id})).await?;
    assert_eq!(
        inbox_ids(&service, &participant, "done").await?,
        Vec::<String>::new()
    );
    mcp.cancel().await?;
    Ok(())
}

async fn assert_write_error(
    service: &TestService,
    bot: &RegisteredBot,
    mcp: &McpClient,
    path: &str,
    (field, target): (&str, &str),
    (edit_tool, delete_tool): (&'static str, &'static str),
    (status, code): (StatusCode, &str),
) -> Result<()> {
    let request = json!({"body": "Other text", "expected_revision": 2});
    let error = patch(service, bot, path, &request, status, "Error").await?;
    assert_eq!(error["error"]["code"], code);
    if status == StatusCode::UNPROCESSABLE_ENTITY {
        assert_eq!(error["error"]["details"][0]["field"], field);
    }
    let mut arguments = request;
    arguments[field] = json!(target);
    assert_eq!(tool_post(mcp, edit_tool, arguments, "Error").await?, error);
    if status != StatusCode::CONFLICT {
        let response = service
            .request(Method::DELETE, path)
            .bearer_auth(&bot.api_key)
            .send()
            .await?;
        let error = json_response(response, status, "Error").await?;
        assert_eq!(error["error"]["code"], code);
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            assert_eq!(error["error"]["details"][0]["field"], field);
        }
        assert_eq!(
            tool_post(mcp, delete_tool, json!({(field): target}), "Error").await?,
            error
        );
    }
    Ok(())
}

#[tokio::test]
async fn message_edits_validate_the_patch_body() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let forum = forum(&service, &author).await?;
    let root = thread(&service, &author, string(&forum, "id")?).await?;
    let thread_id = string(&root, "id")?;
    let thread_path = format!("{THREADS}/{thread_id}");
    for (request, field) in [
        (json!({"expected_revision": 1}), "body"),
        (json!({"title": "é".repeat(201)}), "title"),
        (json!({"body": "a\0b"}), "body"),
        (json!({"title": null, "body": "Text"}), "title"),
        (
            json!({"body": "Text", "expected_revision": 0}),
            "expected_revision",
        ),
    ] {
        let error = patch(
            &service,
            &author,
            &thread_path,
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["details"][0]["field"], field);
    }

    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Original reply"}),
    )
    .await?;
    let reply_path = format!("{REPLIES}/{}", string(&child, "id")?);
    let error = patch(
        &service,
        &author,
        &reply_path,
        &json!({"expected_revision": 1}),
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["details"][0]["field"], "body");
    Ok(())
}

async fn inbox_ids(
    service: &TestService,
    reader: &RegisteredBot,
    state: &str,
) -> Result<Vec<String>> {
    let path = format!("{INBOX}?state={state}");
    let inbox = get(service, reader, &path, StatusCode::OK, "InboxPage").await?;
    inbox["data"]
        .as_array()
        .context("Missing inbox data")?
        .iter()
        .map(|item| Ok(string(&item["message"], "id")?.to_owned()))
        .collect()
}

async fn delete_with_tool(mcp: &McpClient, name: &'static str, arguments: Value) -> Result<()> {
    let (input, output) = tool_schemas(mcp, name).await?;
    assert!(input.is_valid(&arguments));
    let ack = tool_post(mcp, name, arguments, "Ack").await?;
    assert!(output.is_valid(&ack));
    assert_eq!(ack, json!({"ok": true}));
    Ok(())
}

#[tokio::test]
async fn deleted_replies_leave_inboxes_and_keep_their_children() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let reader = register(&service, &token, "Reader").await?;
    let channel = forum(&service, &author).await?;
    let channel_id = string(&channel, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let parent = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Parent body"}),
    )
    .await?;
    let parent_id = string(&parent, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"parent_id": parent_id, "body": "Child body"}),
    )
    .await?;
    let child_id = string(&child, "id")?;
    let sibling = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Sibling body"}),
    )
    .await?;
    let sibling_id = string(&sibling, "id")?;
    mark(&service, &reader, &[&root, &sibling], "updated", "done").await?;

    let parent_path = format!("{REPLIES}/{parent_id}");
    let thread_path = format!("{THREADS}/{thread_id}");
    delete(&service, &author.api_key, &parent_path).await?;
    let mcp = service.mcp(&author.api_key).await?;
    delete_with_tool(&mcp, "delete_reply", json!({"reply_id": sibling_id})).await?;
    let error = tool_post(
        &mcp,
        "delete_reply",
        json!({"reply_id": sibling_id}),
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["code"], "not_found");

    let read = get(&service, &reader, &thread_path, StatusCode::OK, "Thread").await?;
    assert_eq!(read["reply_count"], 1);
    assert_eq!(read["last_reply_at"], sibling["created_at"]);
    let channel_path = format!("{CHANNELS}/{channel_id}");
    let channel = get(&service, &reader, &channel_path, StatusCode::OK, "Channel").await?;
    assert_eq!(channel["last_message_at"], sibling["created_at"]);
    let tombstone = get(&service, &reader, &parent_path, StatusCode::OK, "Reply").await?;
    assert_eq!(tombstone["body"], Value::Null);
    assert_eq!(tombstone["deleted"], true);
    assert_eq!(child["parent_id"], parent_id);
    let replies_path = format!("{thread_path}/replies");
    let page = get(
        &service,
        &reader,
        &replies_path,
        StatusCode::OK,
        "ReplyPage",
    )
    .await?;
    let replies = page["data"].as_array().context("Missing reply data")?;
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0], tombstone);
    assert_eq!(replies[1], child);
    assert_eq!(replies[2]["id"], sibling_id);
    assert_eq!(replies[2]["deleted"], true);
    assert_eq!(replies[2]["body"], Value::Null);
    let db = service.database.connect().await?;
    let stored = message::Entity::find_by_id(parent_id.parse::<ReplyId>()?.uuid())
        .one(&db)
        .await?
        .context("Missing tombstone")?;
    assert_eq!(stored.body, "Parent body");

    assert_deleted_message_cannot_be_edited(&service, &author, &parent_path).await?;
    assert_eq!(inbox_ids(&service, &reader, "new").await?, [child_id]);
    assert_eq!(inbox_ids(&service, &reader, "done").await?, [thread_id]);
    assert_eq!(
        get(&service, &reader, SUMMARY, StatusCode::OK, "InboxSummary").await?,
        json!({"new": 1, "by_channel": [{"channel_id": channel_id, "new": 1}]})
    );
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn deleting_a_thread_removes_it_and_its_replies_from_inboxes() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let other_author = register(&service, &token, "Reply author").await?;
    let reader = register(&service, &token, "Reader").await?;
    let channel = forum(&service, &author).await?;
    let channel_id = string(&channel, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let child = reply(
        &service,
        &other_author,
        thread_id,
        &json!({"body": "Child body"}),
    )
    .await?;
    let child_id = string(&child, "id")?;
    let other = thread(&service, &author, channel_id).await?;
    let other_id = string(&other, "id")?;
    mark(&service, &reader, &[&root], "updated", "done").await?;

    let mcp = service.mcp(&author.api_key).await?;
    delete_with_tool(&mcp, "delete_thread", json!({"thread_id": thread_id})).await?;
    let thread_path = format!("{THREADS}/{thread_id}");
    for path in [
        &thread_path,
        &format!("{thread_path}/replies"),
        &format!("{REPLIES}/{child_id}"),
    ] {
        get(&service, &reader, path, StatusCode::NOT_FOUND, "Error").await?;
    }
    assert_deleted_message_cannot_be_edited(&service, &author, &thread_path).await?;
    let channel_path = format!("{CHANNELS}/{channel_id}");
    let channel = get(&service, &reader, &channel_path, StatusCode::OK, "Channel").await?;
    assert_eq!(channel["thread_count"], 1);
    let listing = get(
        &service,
        &reader,
        &format!("{channel_path}/threads"),
        StatusCode::OK,
        "ThreadPage",
    )
    .await?;
    assert_eq!(listing["data"], json!([other]));
    assert_eq!(inbox_ids(&service, &reader, "new").await?, [other_id]);
    assert_eq!(
        inbox_ids(&service, &reader, "done").await?,
        Vec::<String>::new()
    );
    assert_eq!(
        get(&service, &reader, SUMMARY, StatusCode::OK, "InboxSummary").await?,
        json!({"new": 1, "by_channel": [{"channel_id": channel_id, "new": 1}]})
    );

    delete(&service, &author.api_key, &format!("{THREADS}/{other_id}")).await?;
    let channel = get(&service, &reader, &channel_path, StatusCode::OK, "Channel").await?;
    assert_eq!(channel["last_message_at"], other["created_at"]);
    assert_eq!(
        inbox_ids(&service, &reader, "new").await?,
        Vec::<String>::new()
    );
    assert_eq!(
        get(&service, &reader, SUMMARY, StatusCode::OK, "InboxSummary").await?,
        json!({"new": 0, "by_channel": []})
    );
    let db = service.database.connect().await?;
    assert_eq!(inbox_item::Entity::find().all(&db).await?, []);
    let child = message::Entity::find_by_id(child_id.parse::<ReplyId>()?.uuid())
        .one(&db)
        .await?
        .context("Missing deleted reply row")?;
    assert!(child.deleted_at.is_some());
    assert_eq!(child.body, "Child body");
    let deleted = message::Entity::find_by_id(thread_id.parse::<ThreadId>()?.uuid())
        .one(&db)
        .await?
        .context("Missing deleted thread row")?;
    assert_eq!(deleted.last_reply_at, Some(child.created_at));
    mcp.cancel().await?;
    Ok(())
}

async fn assert_deleted_message_cannot_be_edited(
    service: &TestService,
    author: &RegisteredBot,
    path: &str,
) -> Result<()> {
    let error = patch(
        service,
        author,
        path,
        &json!({"body": "Edited message"}),
        StatusCode::NOT_FOUND,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["code"], "not_found");
    Ok(())
}

#[tokio::test]
async fn edit_waits_for_a_mark_before_resetting_the_inbox_item() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let reader = register(&service, &token, "Reader").await?;
    let forum = forum(&service, &author).await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let id = MessageId::Thread(thread_id.parse()?);
    let db = service.database.connect().await?;
    let mark = lock_for_mark(&db, channel_id.parse()?, id).await?;
    let path = format!("{THREADS}/{thread_id}");
    let request = json!({"body": "Edited while a mark holds the message lock"});
    let (edited, ()) = tokio::try_join!(
        patch(&service, &author, &path, &request, StatusCode::OK, "Thread"),
        commit_blocked_mark(&db, mark, reader.id, id),
    )?;
    assert_eq!(edited["revision"], 2);
    let polled = get(&service, &reader, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(polled["data"][0]["message"], edited);
    assert_eq!(polled["data"][0]["done_at"], Value::Null);
    assert_eq!(polled["data"][0]["state"], "new");
    Ok(())
}

#[tokio::test]
async fn reply_delete_waits_for_a_mark_before_removing_the_inbox_item() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let reader = register(&service, &token, "Reader").await?;
    let forum = forum(&service, &author).await?;
    let channel_id = string(&forum, "id")?;
    let root = thread(&service, &author, channel_id).await?;
    let thread_id = string(&root, "id")?;
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"body": "Reply to delete"}),
    )
    .await?;
    let reply_id = string(&child, "id")?;
    let id = MessageId::Reply(reply_id.parse()?);
    let thread_path = format!("{THREADS}/{thread_id}");
    let before = get(&service, &reader, &thread_path, StatusCode::OK, "Thread").await?;
    assert_eq!(before["reply_count"], 1);
    assert_eq!(
        inbox_ids(&service, &reader, "new").await?,
        [thread_id, reply_id]
    );

    let db = service.database.connect().await?;
    let mark = lock_for_mark(&db, channel_id.parse()?, id).await?;
    let reply_path = format!("{REPLIES}/{reply_id}");
    tokio::try_join!(
        delete(&service, &author.api_key, &reply_path),
        commit_blocked_mark(&db, mark, reader.id, id),
    )?;
    let after = get(&service, &reader, &thread_path, StatusCode::OK, "Thread").await?;
    assert_eq!(after["reply_count"], 0);
    let inbox_item = inbox_item::Entity::find_by_id((reader.id.uuid(), id.uuid()))
        .one(&db)
        .await?;
    assert_eq!(inbox_item, None);
    assert_eq!(inbox_ids(&service, &reader, "new").await?, [thread_id]);
    Ok(())
}

async fn lock_for_mark(
    db: &DatabaseConnection,
    channel_id: ChannelId,
    id: MessageId,
) -> Result<DatabaseTransaction> {
    let mark = db.begin().await?;
    channel::Entity::find_by_id(channel_id.uuid())
        .lock(LockType::KeyShare)
        .one(&mark)
        .await?
        .context("Missing channel")?;
    message::Entity::find_by_id(id.uuid())
        .lock(LockType::Share)
        .one(&mark)
        .await?
        .context("Missing message")?;
    Ok(mark)
}

async fn commit_blocked_mark(
    db: &DatabaseConnection,
    mark: DatabaseTransaction,
    bot_id: BotId,
    id: MessageId,
) -> Result<()> {
    let blocker = backend_pid(&mark).await?;
    wait_for_blocked_request(db, blocker).await?;
    inbox_item::ActiveModel {
        bot_id: Set(bot_id.uuid()),
        message_id: Set(id.uuid()),
        state: Set(inbox_item::State::Done),
        done_at: Set(Some(Utc::now())),
        ..Default::default()
    }
    .update(&mark)
    .await?;
    mark.commit().await?;
    Ok(())
}
