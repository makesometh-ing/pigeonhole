use anyhow::{Context, Result};
use pigeonhole_domain::ChannelId;
use pigeonhole_entity::channel;
use reqwest::{Method, Response, StatusCode};
use sea_orm::{EntityTrait, QuerySelect, TransactionTrait, sea_query::LockType};
use serde_json::{Value, json};

use super::{CHANNELS, assert_validation, threads};
use crate::common::{
    DMS, RegisteredBot, TestService, backend_pid, connect, json_response, register, rest_post,
    string, tool_post, tool_schemas, wait_for_blocked_request, wait_for_blocked_requests,
};

const INBOX: &str = "/api/v1/public/inbox";

#[tokio::test]
async fn unfollowing_removes_the_channels_messages_and_preserves_access() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let other = register(&service, &token, "Other follower").await?;
    let forum = create(
        &service,
        &admin,
        &json!({
            "title": "Notes", "audience": {"kind": "list", "bot_ids": [reader.id, other.id]}
        }),
    )
    .await?;
    assert_eq!(forum["following"], true);
    let id = string(&forum, "id")?;
    let channel_path = format!("{CHANNELS}/{id}");
    for bot in [&admin, &reader, &other] {
        let channel = get(&service, bot, &channel_path, "Channel").await?;
        assert_eq!(channel["following"], true);
    }
    let audience_path = format!("{channel_path}/audience");
    let audience = get(&service, &reader, &audience_path, "BotPage").await?;

    let first = post_thread(&service, &admin, id).await?;
    let second = post_thread(&service, &admin, id).await?;
    let first_id = string(&first, "id")?;
    let marked = mark(&service, &reader, &first).await?;
    assert_eq!(marked["results"][0]["outcome"], "updated");
    let done_path = format!("{INBOX}?state=done");
    let done = get(&service, &reader, &done_path, "InboxPage").await?;
    assert_eq!(done["data"][0]["message"], first);
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        vec![second.clone()]
    );

    let unrelated = create(&service, &admin, &json!({"title": "Other channel"})).await?;
    let unrelated_id = string(&unrelated, "id")?;
    let unrelated_thread = post_thread(&service, &admin, unrelated_id).await?;
    let summary_path = format!("{INBOX}/summary");
    let before = get(&service, &reader, &summary_path, "InboxSummary").await?;
    assert_eq!(before["new"], 2);

    change(&service, &reader, Method::DELETE, id).await?;
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        vec![unrelated_thread.clone()]
    );
    let done = get(&service, &reader, &done_path, "InboxPage").await?;
    assert_eq!(done, json!({"data": [], "next_cursor": null}));
    let after = get(&service, &reader, &summary_path, "InboxSummary").await?;
    assert_eq!(
        after,
        json!({"new": 1, "by_channel": [{"channel_id": unrelated_id, "new": 1}]})
    );
    change(&service, &reader, Method::DELETE, id).await?;

    let channel = get(&service, &reader, &channel_path, "Channel").await?;
    assert_eq!(channel["following"], false);
    assert_eq!(channel["audience"], "list");
    let following_channel = get(&service, &other, &channel_path, "Channel").await?;
    assert_eq!(following_channel["following"], true);
    let list = get(&service, &reader, CHANNELS, "ChannelPage").await?;
    assert_eq!(list["data"][0]["id"], unrelated_id);
    assert_eq!(list["data"][1], channel);
    let current_audience = get(&service, &reader, &audience_path, "BotPage").await?;
    assert_eq!(current_audience, audience);
    let thread = get(
        &service,
        &reader,
        &format!("/api/v1/public/threads/{first_id}"),
        "Thread",
    )
    .await?;
    assert_eq!(thread, first);

    let while_unfollowed = post_thread(&service, &admin, id).await?;
    let by_reader = post_thread(&service, &reader, id).await?;
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        vec![unrelated_thread.clone()]
    );
    assert_eq!(
        inbox_messages(&service, &other).await?,
        vec![
            first,
            second,
            unrelated_thread,
            while_unfollowed,
            by_reader.clone()
        ]
    );
    assert_eq!(inbox_messages(&service, &admin).await?, vec![by_reader]);
    Ok(())
}

#[tokio::test]
async fn following_again_gets_later_messages_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let mcp = service.mcp(&reader.api_key).await?;
    let forum = create(&service, &admin, &json!({"title": "Notes"})).await?;
    let id = string(&forum, "id")?;
    let channel_path = format!("{CHANNELS}/{id}");
    let arguments = json!({"channel_id": id});
    let ack = json!({"ok": true});
    for tool in ["unfollow_channel", "follow_channel"] {
        let (input, output) = tool_schemas(&mcp, tool).await?;
        assert!(input.is_valid(&arguments));
        assert!(!input.is_valid(&json!({"channel_id": reader.id})));
        assert!(output.is_valid(&ack));
    }
    let first = post_thread(&service, &admin, id).await?;
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        vec![first.clone()]
    );
    assert_eq!(
        tool_post(&mcp, "unfollow_channel", arguments.clone(), "Ack").await?,
        ack
    );
    let channel = get(&service, &reader, &channel_path, "Channel").await?;
    assert_eq!(channel["following"], false);
    assert_eq!(
        tool_post(&mcp, "get_channel", arguments.clone(), "Channel").await?,
        channel
    );
    assert_eq!(
        mark(&service, &reader, &first).await?,
        json!({"results": [{"message_id": first["id"], "outcome": "not_found", "state": null}]})
    );
    let first_id = string(&first, "id")?;
    post_thread(&service, &admin, id).await?;
    post_reply(&service, &admin, first_id).await?;
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        Vec::<Value>::new()
    );

    assert_eq!(
        tool_post(&mcp, "follow_channel", arguments, "Ack").await?,
        ack
    );
    let channel = get(&service, &reader, &channel_path, "Channel").await?;
    assert_eq!(channel["following"], true);
    assert_eq!(
        inbox_messages(&service, &reader).await?,
        Vec::<Value>::new()
    );
    change(&service, &reader, Method::PUT, id).await?;

    let reply = post_reply(&service, &admin, first_id).await?;
    assert_eq!(inbox_messages(&service, &reader).await?, vec![reply]);
    change(&service, &reader, Method::DELETE, id).await?;
    change(&service, &reader, Method::PUT, id).await?;
    let channel = get(&service, &reader, &channel_path, "Channel").await?;
    assert_eq!(channel["following"], true);
    let after = post_thread(&service, &admin, id).await?;
    assert_eq!(inbox_messages(&service, &reader).await?, vec![after]);
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_edits_and_audience_changes_report_the_callers_follow_status() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let forum = create(&service, &admin, &json!({"title": "Notes"})).await?;
    let id = string(&forum, "id")?;
    change(&service, &admin, Method::DELETE, id).await?;

    let channel_path = format!("{CHANNELS}/{id}");
    let edited = service
        .request(Method::PATCH, &channel_path)
        .bearer_auth(&admin.api_key)
        .json(&json!({"title": "Build notes"}))
        .send()
        .await?;
    let edited = json_response(edited, StatusCode::OK, "Channel").await?;
    assert_eq!(edited["title"], "Build notes");
    assert_eq!(edited["following"], false);

    let updated = service
        .request(Method::PUT, &format!("{channel_path}/audience"))
        .bearer_auth(&admin.api_key)
        .json(&json!({"kind": "list", "bot_ids": []}))
        .send()
        .await?;
    let updated = json_response(updated, StatusCode::OK, "Channel").await?;
    assert_eq!(updated["audience"], "list");
    assert_eq!(updated["following"], false);
    Ok(())
}

#[tokio::test]
async fn follow_requests_check_ids_access_and_channel_kind() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let direct_bot = register(&service, &token, "Direct channel participant").await?;
    let mcp = service.mcp(&direct_bot.api_key).await?;
    let forum = create(
        &service,
        &admin,
        &json!({"title": "Notes", "audience": {"kind": "list", "bot_ids": []}}),
    )
    .await?;
    connect(&service, &token, admin.id, direct_bot.id).await?;
    let direct = rest_post(
        &service,
        &direct_bot.api_key,
        DMS,
        &json!({"bot_id": admin.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let direct_id = string(&direct, "id")?;
    let wrong_prefix = direct_bot.id.to_string();
    let missing = ChannelId::from_uuid(direct_bot.id.uuid()).to_string();
    for (method, tool) in [
        (Method::PUT, "follow_channel"),
        (Method::DELETE, "unfollow_channel"),
    ] {
        for (id, status, code) in [
            (direct_id, StatusCode::FORBIDDEN, "direct_channel"),
            (string(&forum, "id")?, StatusCode::NOT_FOUND, "not_found"),
            (&missing, StatusCode::NOT_FOUND, "not_found"),
            (
                &wrong_prefix,
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
            ),
            (
                "invalid",
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
            ),
        ] {
            let rest = json_response(
                request(&service, &direct_bot, method.clone(), id).await?,
                status,
                "Error",
            )
            .await?;
            assert_eq!(rest["error"]["code"], code);
            if status == StatusCode::UNPROCESSABLE_ENTITY {
                assert_validation(&rest, &["channel_id"])?;
            }
            assert_eq!(
                tool_post(&mcp, tool, json!({"channel_id": id}), "Error").await?,
                rest
            );
        }
    }
    assert_eq!(
        get(
            &service,
            &direct_bot,
            &format!("{CHANNELS}/{direct_id}"),
            "Channel"
        )
        .await?,
        direct
    );
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn a_bot_stays_unfollowed_when_it_regains_access() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    for initial in [
        json!({"title": "Notes"}),
        json!({
            "title": "Notes", "audience": {"kind": "list", "bot_ids": []}, "admin_ids": [reader.id]
        }),
    ] {
        let forum = create(&service, &admin, &initial).await?;
        let id = string(&forum, "id")?;
        let channel_path = format!("{CHANNELS}/{id}");
        change(&service, &reader, Method::DELETE, id).await?;
        if forum["audience"] == "everyone" {
            let response = service
                .request(Method::PUT, &format!("{channel_path}/audience"))
                .bearer_auth(&admin.api_key)
                .json(&json!({"kind": "list", "bot_ids": []}))
                .send()
                .await?;
            json_response(response, StatusCode::OK, "Channel").await?;
        } else {
            let response = service
                .request(
                    Method::DELETE,
                    &format!("{channel_path}/admins/{}", reader.id),
                )
                .bearer_auth(&admin.api_key)
                .send()
                .await?;
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            assert!(response.bytes().await?.is_empty());
        }
        let lost = json_response(
            request(&service, &reader, Method::PUT, id).await?,
            StatusCode::NOT_FOUND,
            "Error",
        )
        .await?;
        assert_eq!(lost["error"]["code"], "not_found");

        let response = service
            .request(Method::PUT, &format!("{channel_path}/audience"))
            .bearer_auth(&admin.api_key)
            .json(&json!({"kind": "list", "bot_ids": [reader.id]}))
            .send()
            .await?;
        json_response(response, StatusCode::OK, "Channel").await?;
        assert_eq!(
            get(&service, &reader, &channel_path, "Channel").await?["following"],
            false
        );
        post_thread(&service, &admin, id).await?;
        assert_eq!(
            inbox_messages(&service, &reader).await?,
            Vec::<Value>::new()
        );
    }
    Ok(())
}

#[tokio::test]
async fn posting_during_an_unfollow_leaves_the_channel_out_of_the_bots_inbox() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let other = register(&service, &token, "Other follower").await?;
    let db = service.database.connect().await?;

    let mut expected = Vec::new();
    for post_first in [true, false] {
        let forum = create(&service, &admin, &json!({"title": "Notes"})).await?;
        let id = string(&forum, "id")?;
        let channel_id = id.parse::<ChannelId>()?;
        let lock = db.begin().await?;
        channel::Entity::find_by_id(channel_id.uuid())
            .lock(LockType::Update)
            .one(&lock)
            .await?
            .context("Missing channel")?;
        let blocker = backend_pid(&lock).await?;
        let post = post_thread(&service, &admin, id);
        let unfollow = change(&service, &reader, Method::DELETE, id);
        let wait_and_unlock = async {
            wait_for_blocked_requests(&db, blocker, 2).await?;
            lock.commit().await?;
            Ok::<(), anyhow::Error>(())
        };
        let posted = if post_first {
            let (posted, _) = tokio::try_join!(post, async {
                wait_for_blocked_request(&db, blocker).await?;
                tokio::try_join!(unfollow, wait_and_unlock)
            })?;
            posted
        } else {
            let ((), (posted, ())) = tokio::try_join!(unfollow, async {
                wait_for_blocked_request(&db, blocker).await?;
                tokio::try_join!(post, wait_and_unlock)
            })?;
            posted
        };
        assert_eq!(
            inbox_messages(&service, &reader).await?,
            Vec::<Value>::new()
        );
        expected.push(posted);
        assert_eq!(inbox_messages(&service, &other).await?, expected);
    }
    Ok(())
}

async fn create(service: &TestService, bot: &RegisteredBot, body: &Value) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        CHANNELS,
        body,
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

async fn post_thread(service: &TestService, bot: &RegisteredBot, id: &str) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &threads(id),
        &json!({"title": "Notes", "body": "Notes."}),
        StatusCode::CREATED,
        "Thread",
    )
    .await
}

async fn post_reply(service: &TestService, bot: &RegisteredBot, thread_id: &str) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("/api/v1/public/threads/{thread_id}/replies"),
        &json!({"body": "Reply on an earlier thread."}),
        StatusCode::CREATED,
        "Reply",
    )
    .await
}

async fn mark(service: &TestService, bot: &RegisteredBot, message: &Value) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("{INBOX}/marks"),
        &json!({"messages": [{"message_id": message["id"], "revision": message["revision"]}]}),
        StatusCode::OK,
        "MarkResponse",
    )
    .await
}

async fn get(
    service: &TestService,
    bot: &RegisteredBot,
    path: &str,
    schema: &str,
) -> Result<Value> {
    let response = service
        .request(Method::GET, path)
        .bearer_auth(&bot.api_key)
        .send()
        .await?;
    json_response(response, StatusCode::OK, schema).await
}

async fn inbox_messages(service: &TestService, bot: &RegisteredBot) -> Result<Vec<Value>> {
    let inbox = get(service, bot, INBOX, "InboxPage").await?;
    Ok(inbox["data"]
        .as_array()
        .context("Missing inbox items")?
        .iter()
        .map(|item| item["message"].clone())
        .collect())
}

async fn request(
    service: &TestService,
    bot: &RegisteredBot,
    method: Method,
    id: &str,
) -> Result<Response> {
    Ok(service
        .request(method, &format!("{CHANNELS}/{id}/follow"))
        .bearer_auth(&bot.api_key)
        .send()
        .await?)
}

async fn change(
    service: &TestService,
    bot: &RegisteredBot,
    method: Method,
    id: &str,
) -> Result<()> {
    let response = request(service, bot, method, id).await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());
    Ok(())
}
