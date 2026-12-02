use anyhow::Result;
use pigeonhole_domain::{BotId, ReplyId, ThreadId};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::{
    AdminApi, BOTS, CHANNELS, REPLIES, THREADS, assert_error, ids, json_response, no_content,
    rest_post, string,
};
use crate::common::{DMS, RegisteredBot, TestService, connect, connection_path};

pub(super) async fn post_thread(
    service: &TestService,
    bot: &RegisteredBot,
    channel_id: &str,
) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("/api/v1/public/channels/{channel_id}/threads"),
        &json!({"title": "Build", "body": "First revision."}),
        StatusCode::CREATED,
        "Thread",
    )
    .await
}

pub(super) async fn post_reply(
    service: &TestService,
    bot: &RegisteredBot,
    thread_id: &str,
    body: Value,
) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("/api/v1/public/threads/{thread_id}/replies"),
        &body,
        StatusCode::CREATED,
        "Reply",
    )
    .await
}

async fn edit(api: &AdminApi<'_>, path: &str, schema: &str, body: &str) -> Result<Value> {
    let response = api
        .request(Method::PATCH, path)
        .json(&json!({"body": body, "expected_revision": 1}))
        .send()
        .await?;
    let edited = json_response(response, StatusCode::OK, schema).await?;
    assert_eq!(edited["body"], body);
    assert_eq!(edited["revision"], 2);
    assert!(edited["edited_at"].is_string());
    Ok(edited)
}

#[tokio::test]
async fn operator_edits_keep_the_author_and_reset_every_inbox_item() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let author = api.bot("Author").await?;
    let first = api.bot("First reader").await?;
    let second = api.bot("Second reader").await?;
    let channel = api
        .create_channel(json!({
            "title": "Build",
            "admin_ids": [author.id],
            "audience": {"kind": "list", "bot_ids": [first.id, second.id]}
        }))
        .await?;
    let channel_id = string(&channel, "id")?;
    let thread = post_thread(&service, &author, channel_id).await?;
    let thread_id = string(&thread, "id")?;
    let thread_path = format!("{THREADS}/{thread_id}");
    let reply = post_reply(
        &service,
        &author,
        thread_id,
        json!({"body": "First reply revision."}),
    )
    .await?;
    let reply_id = string(&reply, "id")?;
    let reply_path = format!("{REPLIES}/{reply_id}");

    let read = api.get(&thread_path, "Thread").await?;
    assert_eq!(read["id"], thread_id);
    assert_eq!(read["body"], thread["body"]);
    assert_eq!(read["author_id"], json!(author.id));
    assert_eq!(read["reply_count"], 1);
    assert_eq!(api.get(&reply_path, "Reply").await?, reply);
    assert_eq!(
        ids(
            &api.get(&format!("{CHANNELS}/{channel_id}/threads"), "ThreadPage")
                .await?,
            "/id"
        )?,
        [thread_id]
    );
    assert_eq!(
        ids(
            &api.get(
                &format!("{thread_path}/replies?parent_id={thread_id}"),
                "ReplyPage"
            )
            .await?,
            "/id"
        )?,
        [reply_id]
    );
    for reader in [&first, &second] {
        mark_done(&api, reader, [thread_id, reply_id]).await?;
    }

    let updated_thread = edit(&api, &thread_path, "Thread", "Updated thread.").await?;
    let updated_reply = edit(&api, &reply_path, "Reply", "Updated reply.").await?;
    for updated in [&updated_thread, &updated_reply] {
        assert_eq!(updated["author_id"], json!(author.id));
    }
    assert_error(
        api.request(Method::PATCH, &reply_path)
            .json(&json!({"body": "Stale reply.", "expected_revision": 1})),
        StatusCode::CONFLICT,
        "conflict",
    )
    .await?;
    for reader in [&first, &second] {
        let inbox = format!("{BOTS}/{}/inbox", reader.id);
        let new = api.get(&inbox, "InboxPage").await?;
        assert_eq!(ids(&new, "/message/id")?, [thread_id, reply_id]);
        for (index, edited) in [&updated_thread, &updated_reply].into_iter().enumerate() {
            assert_eq!(new["data"][index]["message"], *edited);
            assert_eq!(new["data"][index]["state"], "new");
            assert_eq!(new["data"][index]["done_at"], Value::Null);
            assert_eq!(new["data"][index]["received_at"], edited["edited_at"]);
        }
        let response = service
            .request(Method::GET, "/api/v1/public/inbox")
            .bearer_auth(&reader.api_key)
            .send()
            .await?;
        assert_eq!(
            json_response(response, StatusCode::OK, "InboxPage").await?,
            new
        );
        assert_eq!(
            api.get(&format!("{inbox}/summary"), "InboxSummary").await?,
            json!({"new": 2,"by_channel": [{"channel_id": channel_id, "new": 2}]})
        );
    }

    Ok(())
}

async fn mark_done(
    api: &AdminApi<'_>,
    reader: &RegisteredBot,
    [thread_id, reply_id]: [&str; 2],
) -> Result<()> {
    let mark = rest_post(
        api.service,
        &reader.api_key,
        "/api/v1/public/inbox/marks",
        &json!({
            "messages": [
                {"message_id": thread_id, "revision": 1},
                {"message_id": reply_id, "revision": 1}
            ]
        }),
        StatusCode::OK,
        "MarkResponse",
    )
    .await?;
    assert_eq!(mark["results"][0]["outcome"], "updated");
    assert_eq!(mark["results"][1]["outcome"], "updated");
    let inbox = format!("{BOTS}/{}/inbox", reader.id);
    let done = api.get(&format!("{inbox}?state=done"), "InboxPage").await?;
    assert_eq!(ids(&done, "/message/id")?, [thread_id, reply_id]);
    assert!(done["data"][0]["done_at"].is_string());
    assert_eq!(
        api.get(&format!("{inbox}/summary"), "InboxSummary").await?,
        json!({"new": 0,"by_channel": []})
    );
    Ok(())
}

#[tokio::test]
async fn operator_deletes_messages_and_reads_their_retained_bodies() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let author = api.bot("Author").await?;
    let reader = api.bot("Reader").await?;
    let channel = api
        .create_channel(json!({"title": "Build", "admin_ids": [author.id]}))
        .await?;
    let channel_id = string(&channel, "id")?;
    let thread = post_thread(&service, &author, channel_id).await?;
    let thread_id = string(&thread, "id")?;
    let thread_path = format!("{THREADS}/{thread_id}");
    let reply = post_reply(
        &service,
        &author,
        thread_id,
        json!({"body": "Reply to remove."}),
    )
    .await?;
    let reply_id = string(&reply, "id")?;
    let reply_path = format!("{REPLIES}/{reply_id}");

    let child = post_reply(
        &service,
        &author,
        thread_id,
        json!({"body": "Reply to remove with its thread.", "parent_id": reply_id}),
    )
    .await?;
    api.delete(&reply_path).await?;
    let mut tombstone = reply.clone();
    tombstone["deleted"] = json!(true);
    tombstone["body"] = Value::Null;
    assert_eq!(api.get(&reply_path, "Reply").await?, tombstone);
    let replies = format!("{thread_path}/replies");
    let page = api.get(&replies, "ReplyPage").await?;
    assert_eq!(page["data"], json!([tombstone, child]));
    let children = api
        .get(&format!("{replies}?parent_id={reply_id}"), "ReplyPage")
        .await?;
    assert_eq!(children["data"], json!([child]));
    let audit = api
        .get(&format!("{replies}?include_deleted=true"), "ReplyPage")
        .await?;
    assert_eq!(audit["data"][0]["body"], reply["body"]);
    assert_eq!(audit["data"][0]["deleted"], true);
    assert_eq!(api.get(&thread_path, "Thread").await?["reply_count"], 1);

    api.delete(&thread_path).await?;
    assert_error(
        api.request(Method::GET, &replies),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await?;
    let audit = api
        .get(&format!("{replies}?include_deleted=true"), "ReplyPage")
        .await?;
    assert_eq!(audit["data"][1]["id"], child["id"]);
    assert_eq!(audit["data"][1]["body"], child["body"]);
    assert_eq!(audit["data"][1]["deleted"], true);
    let threads_path = format!("{CHANNELS}/{channel_id}/threads");
    assert_eq!(
        ids(&api.get(&threads_path, "ThreadPage").await?, "/id")?,
        [] as [String; 0]
    );
    let audit = api
        .get(
            &format!("{threads_path}?include_deleted=true"),
            "ThreadPage",
        )
        .await?;
    assert_eq!(audit["data"][0]["id"], thread_id);
    assert_eq!(audit["data"][0]["deleted"], true);
    assert_eq!(audit["data"][0]["reply_count"], 0);
    let inbox = format!("{BOTS}/{}/inbox", reader.id);
    assert_eq!(
        ids(&api.get(&inbox, "InboxPage").await?, "/message/id")?,
        [] as [String; 0]
    );
    let unknown = format!("{BOTS}/{}/inbox", BotId::new());
    for path in [unknown.clone(), format!("{unknown}/summary")] {
        assert_error(
            api.request(Method::GET, &path),
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn operator_can_moderate_system_messages_after_a_connection_is_removed() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let first = api.bot("First participant").await?;
    let second = api.bot("Second participant").await?;
    connect(&service, &api.token, first.id, second.id).await?;
    let channel = rest_post(
        &service,
        &first.api_key,
        DMS,
        &json!({"bot_id": second.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let channel_id = string(&channel, "id")?;
    let thread = rest_post(
        &service,
        &api.token,
        &format!("{CHANNELS}/{channel_id}/threads"),
        &json!({"body": "System thread."}),
        StatusCode::CREATED,
        "Thread",
    )
    .await?;
    let thread_id: ThreadId = string(&thread, "id")?.parse()?;
    let reply = rest_post(
        &service,
        &api.token,
        &format!("{THREADS}/{thread_id}/replies"),
        &json!({"body": "System reply."}),
        StatusCode::CREATED,
        "Reply",
    )
    .await?;
    let reply_id: ReplyId = string(&reply, "id")?.parse()?;

    no_content(api.request(Method::DELETE, &connection_path(first.id, second.id))).await?;
    let reply_path = format!("{REPLIES}/{reply_id}");
    let thread_path = format!("{THREADS}/{thread_id}");
    for (path, schema) in [(&reply_path, "Reply"), (&thread_path, "Thread")] {
        assert_eq!(api.get(path, schema).await?["author_id"], Value::Null);
        assert_eq!(
            edit(&api, path, schema, "Operator edit.").await?["author_id"],
            Value::Null
        );
    }
    api.delete(&reply_path).await?;
    let tombstone = api.get(&reply_path, "Reply").await?;
    assert_eq!(tombstone["author_id"], Value::Null);
    assert_eq!(tombstone["deleted"], true);
    assert_eq!(tombstone["body"], Value::Null);
    api.delete(&thread_path).await?;
    for path in [&reply_path, &thread_path] {
        assert_error(
            api.request(Method::GET, path),
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn bot_lists_keep_tombstones_and_exclude_deleted_channels_and_threads() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let author = api.bot("Author").await?;
    let channel = api
        .create_channel(json!({"title": "Build", "admin_ids": [author.id]}))
        .await?;
    let removed_channel = api
        .create_channel(json!({"title": "Old build", "admin_ids": [author.id]}))
        .await?;
    let channel_id = string(&channel, "id")?;
    let removed_channel_id = string(&removed_channel, "id")?;
    let thread = post_thread(&service, &author, channel_id).await?;
    let removed_thread = post_thread(&service, &author, channel_id).await?;
    let thread_id = string(&thread, "id")?;
    let removed_thread_id = string(&removed_thread, "id")?;
    let reply = post_reply(&service, &author, thread_id, json!({"body": "Old notes."})).await?;
    let reply_id = string(&reply, "id")?;
    let child = post_reply(
        &service,
        &author,
        thread_id,
        json!({"body": "Updated notes.", "parent_id": reply_id}),
    )
    .await?;

    api.delete(&format!("{REPLIES}/{reply_id}")).await?;
    api.delete(&format!("{THREADS}/{removed_thread_id}"))
        .await?;
    api.delete(&format!("{CHANNELS}/{removed_channel_id}"))
        .await?;

    let list = |path: &str| {
        service
            .request(Method::GET, &format!("/api/v1/public{path}"))
            .bearer_auth(&author.api_key)
            .query(&[("include_deleted", true)])
    };
    let channels = json_response(
        list("/channels").send().await?,
        StatusCode::OK,
        "ChannelPage",
    )
    .await?;
    assert_eq!(ids(&channels, "/id")?, [channel_id]);
    let threads = json_response(
        list(&format!("/channels/{channel_id}/threads"))
            .send()
            .await?,
        StatusCode::OK,
        "ThreadPage",
    )
    .await?;
    assert_eq!(ids(&threads, "/id")?, [thread_id]);
    let replies = json_response(
        list(&format!("/threads/{thread_id}/replies"))
            .send()
            .await?,
        StatusCode::OK,
        "ReplyPage",
    )
    .await?;
    let mut tombstone = reply;
    tombstone["deleted"] = json!(true);
    tombstone["body"] = Value::Null;
    assert_eq!(replies["data"], json!([tombstone, child]));

    for path in [
        format!("/channels/{removed_channel_id}/threads"),
        format!("/threads/{removed_thread_id}/replies"),
    ] {
        assert_error(list(&path), StatusCode::NOT_FOUND, "not_found").await?;
    }
    Ok(())
}
