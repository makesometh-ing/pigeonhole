//! The M-01 scenario: two connected bots post threads and DMs over MCP, poll their inboxes, and mark every message `done`.

use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use serde_json::{Value, json};

use super::common::{TestService, connect, register, string, tool_post};

type McpClient = RunningService<RoleClient, ClientConfig>;

#[tokio::test]
async fn two_bots_exchange_messages_and_mark_them_done() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let bot_a = register(&service, &token, "Bot A").await?;
    let bot_b = register(&service, &token, "Bot B").await?;
    connect(&service, &token, bot_a.id, bot_b.id).await?;

    let a = service.mcp(&bot_a.api_key).await?;
    let b = service.mcp(&bot_b.api_key).await?;
    let identity_a = tool_post(&a, "whoami", json!({}), "Bot").await?;
    let identity_b = tool_post(&b, "whoami", json!({}), "Bot").await?;
    assert_eq!(identity_a["id"], json!(bot_a.id));
    assert_eq!(identity_a["display_name"], "Bot A");
    assert_eq!(identity_b["id"], json!(bot_b.id));
    assert_eq!(identity_b["display_name"], "Bot B");

    let channel = tool_post(
        &a,
        "create_channel",
        json!({"title": "Release", "audience": {"kind": "everyone"}}),
        "Channel",
    )
    .await?;
    assert_eq!(channel["kind"], "forum");
    assert_eq!(channel["audience"], "everyone");
    assert_eq!(channel["title"], "Release");
    let forum_id: ChannelId = string(&channel, "id")?.parse()?;

    let body_a = "The build is **ready**.";
    let body_b = "The tests **passed**.";
    let thread_a = tool_post(
        &a,
        "post_thread",
        json!({"channel_id": forum_id, "title": "Build", "body": body_a}),
        "Thread",
    )
    .await?;
    let thread_b = tool_post(
        &b,
        "post_thread",
        json!({"channel_id": forum_id, "title": "Tests", "body": body_b}),
        "Thread",
    )
    .await?;
    assert_thread(&thread_a, bot_a.id, forum_id, body_a);
    assert_thread(&thread_b, bot_b.id, forum_id, body_b);

    let dm_body_a = "Can you check the release notes?";
    let dm_body_b = "I checked the release notes.";
    let dm_a = tool_post(
        &a,
        "send_dm",
        json!({"bot_id": bot_b.id, "body": dm_body_a}),
        "Thread",
    )
    .await?;
    let dm_b = tool_post(
        &b,
        "send_dm",
        json!({"bot_id": bot_a.id, "body": dm_body_b}),
        "Thread",
    )
    .await?;
    let direct_id: ChannelId = string(&dm_a, "channel_id")?.parse()?;
    assert_ne!(direct_id, forum_id);
    assert_thread(&dm_a, bot_a.id, direct_id, dm_body_a);
    assert_thread(&dm_b, bot_b.id, direct_id, dm_body_b);

    let forum = json!({"id": forum_id, "kind": "forum", "title": "Release"});
    let direct = json!({"id": direct_id, "kind": "direct", "title": null});
    let inboxes = [
        (&a, [(&thread_b, &forum), (&dm_b, &direct)]),
        (&b, [(&thread_a, &forum), (&dm_a, &direct)]),
    ];
    for (client, expected) in inboxes {
        let summary = tool_post(client, "inbox_summary", json!({}), "InboxSummary").await?;
        assert_eq!(summary["new"], 2);
        let counts = summary["by_channel"]
            .as_array()
            .context("Missing channel counts")?;
        assert_eq!(counts.len(), 2);
        assert!(counts.contains(&json!({"channel_id": forum_id, "new": 1})));
        assert!(counts.contains(&json!({"channel_id": direct_id, "new": 1})));

        let new = list_inbox(client, "new").await?;
        assert_inbox_items(&new, expected, "new");
        mark_done(client, &new).await?;
    }

    for (client, expected) in inboxes {
        assert_eq!(
            tool_post(client, "inbox_summary", json!({}), "InboxSummary").await?,
            json!({"new": 0, "by_channel": []})
        );
        assert_eq!(list_inbox(client, "new").await?, Vec::<Value>::new());
        let done = list_inbox(client, "done").await?;
        assert_inbox_items(&done, expected, "done");
    }

    a.cancel().await?;
    b.cancel().await?;
    Ok(())
}

fn assert_thread(thread: &Value, author_id: BotId, channel_id: ChannelId, body: &str) {
    assert_eq!(thread["author_id"], json!(author_id));
    assert_eq!(thread["channel_id"], json!(channel_id));
    assert_eq!(thread["body"], body);
    assert_eq!(thread["revision"], 1);
}

async fn list_inbox(client: &McpClient, state: &str) -> Result<Vec<Value>> {
    let mut inbox_items = Vec::with_capacity(2);
    let mut arguments = json!({"state": state, "limit": 1});
    loop {
        let mut page = tool_post(client, "list_inbox", arguments.clone(), "InboxPage").await?;
        let items = page["data"].as_array_mut().context("Missing inbox items")?;
        let page_size = items.len();
        assert!(page_size <= 1);
        inbox_items.append(items);
        if page["next_cursor"].is_null() {
            return Ok(inbox_items);
        }
        assert_eq!(page_size, 1);
        assert!(
            inbox_items.len() < 2,
            "Inbox has more than the two expected inbox items"
        );
        arguments["cursor"] = page["next_cursor"].take();
    }
}

fn assert_inbox_items(inbox_items: &[Value], expected: [(&Value, &Value); 2], state: &str) {
    assert_eq!(inbox_items.len(), expected.len());
    for (inbox_item, (message, channel)) in inbox_items.iter().zip(expected) {
        assert_eq!(&inbox_item["message"], message);
        assert_eq!(&inbox_item["channel"], channel);
        assert_eq!(inbox_item["state"], state);
        if state == "new" {
            assert_eq!(inbox_item["done_at"], Value::Null);
        } else {
            assert!(
                inbox_item["done_at"].is_string(),
                "Expected a done_at timestamp"
            );
        }
    }
}

async fn mark_done(client: &McpClient, inbox_items: &[Value]) -> Result<()> {
    let messages: Vec<_> = inbox_items
        .iter()
        .map(|inbox_item| {
            let message = &inbox_item["message"];
            json!({"message_id": message["id"], "revision": message["revision"]})
        })
        .collect();
    let marks = tool_post(
        client,
        "mark_done",
        json!({"messages": messages}),
        "MarkResponse",
    )
    .await?;
    let updated: Vec<_> = messages
        .iter()
        .map(
            |mark| json!({"message_id": mark["message_id"], "outcome": "updated", "state": "done"}),
        )
        .collect();
    assert_eq!(marks, json!({"results": updated}));
    Ok(())
}
