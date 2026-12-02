use anyhow::{Context, Result};
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::bot;
use reqwest::{Method, StatusCode};
use sea_orm::{ActiveModelTrait, Set, TransactionTrait};
use serde_json::{Value, json};

use super::common::{
    DMS, RegisteredBot, TestService, backend_pid, connect, connection_path, json_response,
    register, rest_post, string, tool_post, validate, wait_for_blocked_request,
};

const ADMIN: &str = "/api/v1/admin";
const PUBLIC: &str = "/api/v1/public";

#[tokio::test]
async fn operator_posts_threads_and_nested_replies_to_followers() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let second = register(&service, &token, "Second").await?;
    let unfollowed = register(&service, &token, "Unfollowed").await?;
    let forum = create_forum(&service, &first, &json!({"title": "Planning"})).await?;
    let channel_id = string(&forum, "id")?;
    let response = service
        .request(
            Method::DELETE,
            &format!("{PUBLIC}/channels/{channel_id}/follow"),
        )
        .bearer_auth(&unfollowed.api_key)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());

    let threads = format!("{ADMIN}/channels/{channel_id}/threads");
    let root = post_thread(
        &service,
        &token,
        &threads,
        &json!({
            "title": "Schedule", "body": "Please review the schedule."
        }),
    )
    .await?;
    assert_eq!(root["author_id"], Value::Null);
    assert_eq!(root["reply_count"], 0);
    let attributed_thread = post_thread(
        &service,
        &token,
        &threads,
        &json!({
            "title": "Agenda", "body": "Please add agenda items.", "as_bot_id": first.id
        }),
    )
    .await?;
    assert_eq!(attributed_thread["author_id"], json!(first.id));

    let thread_id = string(&root, "id")?;
    let replies = format!("{ADMIN}/threads/{thread_id}/replies");
    let reply = post_reply(
        &service,
        &token,
        &replies,
        &json!({"body": "The schedule is ready."}),
    )
    .await?;
    assert_eq!(reply["author_id"], Value::Null);
    assert_eq!(reply["parent_id"], root["id"]);
    assert_eq!(reply["depth"], 1);

    let nested = post_reply(
        &service,
        &token,
        &replies,
        &json!({
            "parent_id": reply["id"], "body": "I reviewed the schedule.", "as_bot_id": first.id
        }),
    )
    .await?;
    assert_eq!(nested["author_id"], json!(first.id));
    assert_eq!(nested["parent_id"], reply["id"]);
    assert_eq!(nested["depth"], 2);

    let response = service
        .request(Method::GET, &format!("{PUBLIC}/threads/{thread_id}"))
        .bearer_auth(&first.api_key)
        .send()
        .await?;
    let current_root = json_response(response, StatusCode::OK, "Thread").await?;
    assert_eq!(current_root["reply_count"], 2);
    assert_eq!(current_root["last_reply_at"], nested["created_at"]);
    let response = service
        .request(Method::GET, &format!("{PUBLIC}/channels/{channel_id}"))
        .bearer_auth(&first.api_key)
        .send()
        .await?;
    let current_channel = json_response(response, StatusCode::OK, "Channel").await?;
    assert_eq!(current_channel["thread_count"], 2);
    assert_eq!(current_channel["last_message_at"], nested["created_at"]);

    assert_new_inbox(&service, &first, &[&current_root, &reply]).await?;
    assert_new_inbox(
        &service,
        &second,
        &[&current_root, &attributed_thread, &reply, &nested],
    )
    .await?;
    assert_new_inbox(&service, &unfollowed, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn operator_post_routes_check_credentials_author_and_request_fields() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let outsider = register(&service, &token, "Outside the audience").await?;
    let forum = create_forum(
        &service,
        &first,
        &json!({"title": "Restricted", "audience": {"kind": "list", "bot_ids": []}}),
    )
    .await?;
    let channel_id = string(&forum, "id")?;
    let threads = format!("{ADMIN}/channels/{channel_id}/threads");
    let thread_body = json!({"title": "One", "body": "Thread body."});
    let thread = post_thread(&service, &token, &threads, &thread_body).await?;
    let replies = format!("{ADMIN}/threads/{}/replies", string(&thread, "id")?);
    let reply_body = json!({"body": "Reply body."});

    for (path, body) in [(&threads, thread_body), (&replies, reply_body)] {
        let error = rest_post(
            &service,
            &first.api_key,
            path,
            &body,
            StatusCode::UNAUTHORIZED,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "unauthorized");

        let mut body = body;
        body["as_bot_id"] = json!(outsider.id);
        let error = rest_post(
            &service,
            &token,
            path,
            &body,
            StatusCode::FORBIDDEN,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "forbidden");

        body["as_bot_id"] = json!(BotId::new());
        let error = rest_post(
            &service,
            &token,
            path,
            &body,
            StatusCode::NOT_FOUND,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "not_found");
        assert_eq!(error["error"]["message"], "Bot not found.");

        for invalid in [json!(channel_id), Value::Null] {
            body["as_bot_id"] = invalid;
            assert_invalid(&service, &token, path, &body, "as_bot_id").await?;
        }
    }
    assert_invalid(
        &service,
        &token,
        &threads,
        &json!({"body": "Title is required."}),
        "title",
    )
    .await?;
    assert_invalid(
        &service,
        &token,
        &replies,
        &json!({
            "body": "Unknown parent.", "parent_id": pigeonhole_domain::ReplyId::new()
        }),
        "parent_id",
    )
    .await?;
    assert_new_inbox(&service, &first, &[&thread]).await?;
    assert_new_inbox(&service, &outsider, &[]).await?;
    Ok(())
}

#[tokio::test]
async fn operator_post_routes_reject_unknown_deleted_and_wrong_prefix_ids() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Author").await?;
    let forum = create_forum(&service, &bot, &json!({"title": "Planning"})).await?;
    let channel_id = string(&forum, "id")?;
    let thread_body =
        json!({"title": "Schedule", "body": "Please review the schedule.", "as_bot_id": bot.id});
    let root = post_thread(
        &service,
        &token,
        &format!("{ADMIN}/channels/{channel_id}/threads"),
        &thread_body,
    )
    .await?;
    let thread_id = string(&root, "id")?;
    let reply_body = json!({"body": "Reply body."});

    for (path, body, field) in [
        (
            format!("{ADMIN}/channels/{thread_id}/threads"),
            &thread_body,
            "channel_id",
        ),
        (
            format!("{ADMIN}/threads/{channel_id}/replies"),
            &reply_body,
            "thread_id",
        ),
    ] {
        assert_invalid(&service, &token, &path, body, field).await?;
    }

    let unknown_channel = ChannelId::new();
    let unknown_thread = ThreadId::new();
    for (public_path, missing_path, deleted_path, body, message) in [
        (
            format!("{PUBLIC}/threads/{thread_id}"),
            format!("{ADMIN}/threads/{unknown_thread}/replies"),
            format!("{ADMIN}/threads/{thread_id}/replies"),
            &reply_body,
            "Thread not found.",
        ),
        (
            format!("{PUBLIC}/channels/{channel_id}"),
            format!("{ADMIN}/channels/{unknown_channel}/threads"),
            format!("{ADMIN}/channels/{channel_id}/threads"),
            &thread_body,
            "Channel not found.",
        ),
    ] {
        let response = service
            .request(Method::DELETE, &public_path)
            .bearer_auth(&bot.api_key)
            .send()
            .await?;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.bytes().await?.is_empty());
        for path in [missing_path, deleted_path] {
            let error = rest_post(
                &service,
                &token,
                &path,
                body,
                StatusCode::NOT_FOUND,
                "Error",
            )
            .await?;
            assert_eq!(error["error"]["code"], "not_found");
            assert_eq!(error["error"]["message"], message);
        }
    }
    Ok(())
}

#[tokio::test]
async fn operator_cannot_post_as_a_disabled_bot() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let forum = create_forum(&service, &author, &json!({"title": "Planning"})).await?;
    let channel_id = string(&forum, "id")?;
    let threads = format!("{ADMIN}/channels/{channel_id}/threads");
    let system_thread = post_thread(
        &service,
        &token,
        &threads,
        &json!({
            "title": "Schedule", "body": "Please review the schedule."
        }),
    )
    .await?;
    let thread_id = string(&system_thread, "id")?;
    let db = service.database.connect().await?;
    let disable = db.begin().await?;
    bot::ActiveModel {
        id: Set(author.id.uuid()),
        disabled_at: Set(Some(Utc::now())),
        ..Default::default()
    }
    .update(&disable)
    .await?;
    let blocker = backend_pid(&disable).await?;
    let thread_body = json!({"title": "Agenda", "body": "Agenda items.", "as_bot_id": author.id});
    let (thread_error, ()) = tokio::try_join!(
        rest_post(
            &service,
            &token,
            &threads,
            &thread_body,
            StatusCode::FORBIDDEN,
            "Error"
        ),
        async {
            wait_for_blocked_request(&db, blocker).await?;
            disable.commit().await?;
            Ok(())
        },
    )?;
    let reply_error = rest_post(
        &service,
        &token,
        &format!("{ADMIN}/threads/{thread_id}/replies"),
        &json!({"body": "Reply body.", "as_bot_id": author.id}),
        StatusCode::FORBIDDEN,
        "Error",
    )
    .await?;
    assert_eq!(thread_error["error"]["code"], "forbidden");
    assert_eq!(
        thread_error["error"]["message"],
        "The chosen bot must be enabled."
    );
    assert_eq!(reply_error, thread_error);
    Ok(())
}

#[tokio::test]
async fn bots_cannot_edit_or_delete_system_author_messages() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot = register(&service, &token, "Channel admin").await?;
    let channel = create_forum(&service, &bot, &json!({"title": "Planning"})).await?;
    let root = post_thread(
        &service,
        &token,
        &format!("{ADMIN}/channels/{}/threads", string(&channel, "id")?),
        &json!({"title": "Original thread", "body": "Thread body."}),
    )
    .await?;
    let thread_id = string(&root, "id")?;
    let reply = post_reply(
        &service,
        &token,
        &format!("{ADMIN}/threads/{thread_id}/replies"),
        &json!({"body": "Reply body."}),
    )
    .await?;
    let reply_id = string(&reply, "id")?;
    let mcp = service.mcp(&bot.api_key).await?;
    for (path, id_field, id, edit_tool, delete_tool) in [
        (
            format!("{PUBLIC}/threads/{thread_id}"),
            "thread_id",
            thread_id,
            "edit_thread",
            "delete_thread",
        ),
        (
            format!("{PUBLIC}/replies/{reply_id}"),
            "reply_id",
            reply_id,
            "edit_reply",
            "delete_reply",
        ),
    ] {
        let changes = json!({"body": "Replacement body."});
        let edited = service
            .request(Method::PATCH, &path)
            .bearer_auth(&bot.api_key)
            .json(&changes)
            .send()
            .await?;
        let edit_error = json_response(edited, StatusCode::FORBIDDEN, "Error").await?;
        assert_eq!(edit_error["error"]["code"], "forbidden");
        let deleted = service
            .request(Method::DELETE, &path)
            .bearer_auth(&bot.api_key)
            .send()
            .await?;
        let delete_error = json_response(deleted, StatusCode::FORBIDDEN, "Error").await?;
        assert_eq!(delete_error["error"]["code"], "forbidden");
        assert_eq!(
            tool_post(
                &mcp,
                edit_tool,
                json!({id_field: id, "body": changes["body"]}),
                "Error"
            )
            .await?,
            edit_error
        );
        assert_eq!(
            tool_post(&mcp, delete_tool, json!({id_field: id}), "Error").await?,
            delete_error
        );
    }
    mcp.cancel().await?;
    let mut root = root;
    root["reply_count"] = json!(1);
    root["last_reply_at"] = reply["created_at"].clone();
    assert_new_inbox(&service, &bot, &[&root, &reply]).await?;
    Ok(())
}

#[tokio::test]
async fn operator_posts_dms_as_system_author_or_connected_participant() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First").await?;
    let second = register(&service, &token, "Second").await?;
    let outsider = register(&service, &token, "Outside the direct channel").await?;
    connect(&service, &token, first.id, second.id).await?;
    let direct = rest_post(
        &service,
        &first.api_key,
        DMS,
        &json!({"bot_id": second.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let channel_id = string(&direct, "id")?;
    let threads = format!("{ADMIN}/channels/{channel_id}/threads");

    let attributed = post_thread(
        &service,
        &token,
        &threads,
        &json!({
            "body": "From a participant.", "as_bot_id": first.id
        }),
    )
    .await?;
    assert_eq!(attributed["author_id"], json!(first.id));
    let replies = format!("{ADMIN}/threads/{}/replies", string(&attributed, "id")?);

    for path in [&threads, &replies] {
        let error = rest_post(
            &service,
            &token,
            path,
            &json!({
                "body": "From outside the direct channel.", "as_bot_id": outsider.id
            }),
            StatusCode::FORBIDDEN,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "forbidden");
    }

    let response = service
        .request(Method::DELETE, &connection_path(first.id, second.id))
        .bearer_auth(&token)
        .send()
        .await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());

    for path in [&threads, &replies] {
        let error = rest_post(
            &service,
            &token,
            path,
            &json!({
                "body": "From a participant.", "as_bot_id": first.id
            }),
            StatusCode::FORBIDDEN,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "not_connected");
    }
    let root = post_thread(
        &service,
        &token,
        &threads,
        &json!({"body": "From the operator."}),
    )
    .await?;
    assert_eq!(root["title"], Value::Null);
    assert_eq!(root["author_id"], Value::Null);
    let reply = post_reply(
        &service,
        &token,
        &replies,
        &json!({"body": "From the operator."}),
    )
    .await?;
    assert_eq!(reply["author_id"], Value::Null);
    let mut attributed = attributed;
    attributed["reply_count"] = json!(1);
    attributed["last_reply_at"] = reply["created_at"].clone();
    assert_new_inbox(&service, &first, &[&root, &reply]).await?;
    assert_new_inbox(&service, &second, &[&attributed, &root, &reply]).await?;
    assert_new_inbox(&service, &outsider, &[]).await?;
    Ok(())
}

async fn create_forum(service: &TestService, bot: &RegisteredBot, body: &Value) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("{PUBLIC}/channels"),
        body,
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

async fn post_thread(
    service: &TestService,
    token: &str,
    path: &str,
    body: &Value,
) -> Result<Value> {
    validate("AdminCreateThreadRequest", body)?;
    rest_post(service, token, path, body, StatusCode::CREATED, "Thread").await
}

async fn post_reply(service: &TestService, token: &str, path: &str, body: &Value) -> Result<Value> {
    validate("AdminCreateReplyRequest", body)?;
    rest_post(service, token, path, body, StatusCode::CREATED, "Reply").await
}

async fn assert_invalid(
    service: &TestService,
    token: &str,
    path: &str,
    body: &Value,
    field: &str,
) -> Result<()> {
    let error = rest_post(
        service,
        token,
        path,
        body,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_eq!(error["error"]["code"], "validation_failed");
    assert_eq!(error["error"]["details"][0]["field"], field);
    Ok(())
}

async fn assert_new_inbox(
    service: &TestService,
    bot: &RegisteredBot,
    expected: &[&Value],
) -> Result<()> {
    let response = service
        .request(Method::GET, &format!("{PUBLIC}/inbox"))
        .bearer_auth(&bot.api_key)
        .send()
        .await?;
    let rest = json_response(response, StatusCode::OK, "InboxPage").await?;
    let mcp = service.mcp(&bot.api_key).await?;
    let inbox = tool_post(&mcp, "list_inbox", json!({}), "InboxPage").await?;
    assert_eq!(inbox, rest);
    let messages: Vec<_> = inbox["data"]
        .as_array()
        .context("Missing inbox data")?
        .iter()
        .map(|item| {
            assert_eq!(item["state"], "new");
            &item["message"]
        })
        .collect();
    assert_eq!(messages, expected);
    mcp.cancel().await?;
    Ok(())
}
