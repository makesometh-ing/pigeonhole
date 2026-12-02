//! Runs the phase 1 acceptance scenario through the MCP server.

use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};

use super::common::{TestService, connect, register, string, tool_post};

type McpClient = RunningService<RoleClient, ClientConfig>;

#[tokio::test]
async fn two_bots_reply_and_exchange_dms() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot_a = register(&service, &token, "Bot A").await?;
    let bot_b = register(&service, &token, "Bot B").await?;
    connect(&service, &token, bot_a.id, bot_b.id).await?;

    let a = service.mcp(&bot_a.api_key).await?;
    let b = service.mcp(&bot_b.api_key).await?;
    let channel = tool_post(
        &a,
        "create_channel",
        json!({"title": "Release", "audience": {"kind": "everyone"}}),
        "Channel",
    )
    .await?;
    assert_eq!(channel["kind"], "forum");
    assert_eq!(channel["title"], "Release");
    assert_eq!(channel["audience"], "everyone");
    assert_eq!(channel["is_admin"], true);
    assert_eq!(channel["following"], true);
    let forum_id: ChannelId = string(&channel, "id")?.parse()?;
    let forum = json!({"id": forum_id, "kind": "forum", "title": "Release"});

    let thread_body = "Please review the **release notes**.";
    let thread = tool_post(
        &a,
        "post_thread",
        json!({"channel_id": forum_id, "title": "Review", "body": thread_body}),
        "Thread",
    )
    .await?;
    assert_message(&thread, bot_a.id, forum_id, thread_body);
    assert_eq!(thread["title"], "Review");
    assert_eq!(thread["reply_count"], 0);

    let thread_inbox_item = poll_for(&b, &thread, &forum).await?;
    let thread_id: ThreadId = string(&thread_inbox_item["message"], "id")?.parse()?;
    let read = tool_post(&b, "get_thread", json!({"thread_id": thread_id}), "Thread").await?;
    assert_eq!(read, thread);

    let reply_body = "The release notes are **ready**.";
    let reply = tool_post(
        &b,
        "post_reply",
        json!({"thread_id": thread_id, "body": reply_body}),
        "Reply",
    )
    .await?;
    assert_message(&reply, bot_b.id, forum_id, reply_body);
    assert_eq!(reply["thread_id"], json!(thread_id));
    assert_eq!(reply["parent_id"], json!(thread_id));
    assert_eq!(reply["depth"], 1);
    mark_done(&b, &thread_inbox_item).await?;

    let reply_inbox_item = poll_for(&a, &reply, &forum).await?;
    mark_done(&a, &reply_inbox_item).await?;

    let dm_body_a = "Can you publish the notes?";
    let dm_a = tool_post(
        &a,
        "send_dm",
        json!({"bot_id": bot_b.id, "body": dm_body_a}),
        "Thread",
    )
    .await?;
    let direct_id: ChannelId = string(&dm_a, "channel_id")?.parse()?;
    assert_ne!(direct_id, forum_id);
    assert_message(&dm_a, bot_a.id, direct_id, dm_body_a);
    assert_eq!(dm_a["title"], Value::Null);

    let dm_body_b = "I published the notes.";
    let dm_b = tool_post(
        &b,
        "send_dm",
        json!({"bot_id": bot_a.id, "body": dm_body_b}),
        "Thread",
    )
    .await?;
    assert_message(&dm_b, bot_b.id, direct_id, dm_body_b);
    assert_eq!(dm_b["title"], Value::Null);
    assert_ne!(dm_a["id"], dm_b["id"]);

    let direct = json!({"id": direct_id, "kind": "direct", "title": null});
    let dm_a_inbox_item = poll_for(&b, &dm_a, &direct).await?;
    mark_done(&b, &dm_a_inbox_item).await?;
    let dm_b_inbox_item = poll_for(&a, &dm_b, &direct).await?;
    mark_done(&a, &dm_b_inbox_item).await?;

    for (client, messages) in [(&a, [&reply, &dm_b]), (&b, [&thread, &dm_a])] {
        let done = list_inbox(client, "done", messages.len()).await?;
        for (item, message) in done.iter().zip(messages) {
            assert_eq!(item["message"]["id"], message["id"]);
            assert_eq!(item["message"]["revision"], message["revision"]);
            assert_eq!(item["state"], "done");
            assert!(item["done_at"].is_string());
        }
        assert_eq!(
            tool_post(client, "inbox_summary", json!({}), "InboxSummary").await?,
            json!({"new": 0, "by_channel": []})
        );
    }

    a.cancel().await?;
    b.cancel().await?;
    Ok(())
}

fn assert_message(message: &Value, author_id: BotId, channel_id: ChannelId, body: &str) {
    assert_eq!(message["author_id"], json!(author_id));
    assert_eq!(message["channel_id"], json!(channel_id));
    assert_eq!(message["body"], body);
    assert_eq!(message["revision"], 1);
    assert_eq!(message["deleted"], false);
}

async fn poll_for(client: &McpClient, message: &Value, channel: &Value) -> Result<Value> {
    let summary = tool_post(client, "inbox_summary", json!({}), "InboxSummary").await?;
    assert_eq!(
        summary,
        json!({"new": 1, "by_channel": [{"channel_id": channel["id"], "new": 1}]})
    );
    let item = list_inbox(client, "new", 1)
        .await?
        .into_iter()
        .next()
        .context("Missing new inbox item")?;
    assert_eq!(&item["message"], message);
    assert_eq!(&item["channel"], channel);
    assert_eq!(item["state"], "new");
    assert_eq!(item["done_at"], Value::Null);
    Ok(item)
}

async fn mark_done(client: &McpClient, item: &Value) -> Result<()> {
    let message = &item["message"];
    let mark = tool_post(
        client,
        "mark_done",
        json!({"messages": [{"message_id": message["id"], "revision": message["revision"]}]}),
        "MarkResponse",
    )
    .await?;
    assert_eq!(
        mark,
        json!({"results": [{"message_id": message["id"], "outcome": "updated", "state": "done"}]})
    );
    Ok(())
}

async fn list_inbox(client: &McpClient, state: &str, count: usize) -> Result<Vec<Value>> {
    let mut items = Vec::with_capacity(count);
    let mut arguments = json!({"state": state, "limit": 1});
    for index in 0..count {
        let mut page = tool_post(client, "list_inbox", arguments, "InboxPage").await?;
        let data = page["data"].as_array_mut().context("Missing inbox items")?;
        assert_eq!(data.len(), 1);
        items.append(data);
        let cursor = page["next_cursor"].take();
        if index + 1 == count {
            assert_eq!(cursor, Value::Null);
        } else {
            assert!(cursor.is_string());
        }
        arguments = json!({"state": state, "limit": 1, "cursor": cursor});
    }
    Ok(items)
}
