//! Polls and marks over REST and MCP against Postgres.

use anyhow::{Context, Result};
use pigeonhole_domain::{ChannelId, ReplyId, ThreadId};
use pigeonhole_entity::{channel, inbox_item, message};
use reqwest::{Method, StatusCode};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use sea_orm::sea_query::LockType;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set, TransactionTrait,
};
use serde_json::{Value, json};

use super::common::{
    TestService, connect, json_response, register, string, tool_post, tool_schemas, validate,
};

const CHANNELS: &str = "/api/v1/public/channels";
const INBOX: &str = "/api/v1/public/inbox";
const SUMMARY: &str = "/api/v1/public/inbox/summary";
const MARKS: &str = "/api/v1/public/inbox/marks";

type McpClient = RunningService<RoleClient, ClientConfig>;

struct Fixture {
    service: TestService,
    author: String,
    token: String,
}

struct Reader {
    key: String,
    mcp: McpClient,
}

impl Fixture {
    async fn start() -> Result<Self> {
        let service = TestService::start().await?;
        let token = service.login().await?;
        let author = register(&service, &token, "Author").await?.api_key;
        Ok(Self {
            service,
            author,
            token,
        })
    }

    async fn reader(&self, display_name: &str) -> Result<Reader> {
        let key = register(&self.service, &self.token, display_name)
            .await?
            .api_key;
        let mcp = self.service.mcp(&key).await?;
        Ok(Reader { key, mcp })
    }

    async fn channel(&self, title: &str) -> Result<Value> {
        let response = self
            .service
            .request(Method::POST, CHANNELS)
            .bearer_auth(&self.author)
            .json(&json!({"title": title}))
            .send()
            .await?;
        json_response(response, StatusCode::CREATED, "Channel").await
    }

    async fn thread(&self, channel: &Value, key: &str, title: &str) -> Result<Value> {
        let path = format!("{CHANNELS}/{}/threads", string(channel, "id")?);
        let response = self
            .service
            .request(Method::POST, &path)
            .bearer_auth(key)
            .json(&json!({"title": title, "body": "Ready for review."}))
            .send()
            .await?;
        json_response(response, StatusCode::CREATED, "Thread").await
    }

    async fn summary(&self, reader: &Reader) -> Result<Value> {
        let response = self
            .service
            .request(Method::GET, SUMMARY)
            .bearer_auth(&reader.key)
            .send()
            .await?;
        let body = json_response(response, StatusCode::OK, "InboxSummary").await?;
        assert_eq!(
            tool_post(&reader.mcp, "inbox_summary", json!({}), "InboxSummary").await?,
            body
        );
        Ok(body)
    }

    async fn page(
        &self,
        reader: &Reader,
        state: Option<&str>,
        limit: Option<u64>,
        cursor: Option<&str>,
    ) -> Result<Value> {
        let mut request = self
            .service
            .request(Method::GET, INBOX)
            .bearer_auth(&reader.key);
        let mut arguments = json!({});
        if let Some(state) = state {
            request = request.query(&[("state", state)]);
            arguments["state"] = json!(state);
        }
        if let Some(limit) = limit {
            request = request.query(&[("limit", limit)]);
            arguments["limit"] = json!(limit);
        }
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
            arguments["cursor"] = json!(cursor);
        }
        let body = json_response(request.send().await?, StatusCode::OK, "InboxPage").await?;
        assert_eq!(
            tool_post(&reader.mcp, "list_inbox", arguments, "InboxPage").await?,
            body
        );
        Ok(body)
    }

    async fn mark(
        &self,
        key: &str,
        request: &Value,
        status: StatusCode,
        definition: &str,
    ) -> Result<Value> {
        let response = self
            .service
            .request(Method::POST, MARKS)
            .bearer_auth(key)
            .json(request)
            .send()
            .await?;
        json_response(response, status, definition).await
    }
}

fn data(page: &Value) -> Result<&[Value]> {
    page["data"]
        .as_array()
        .map(Vec::as_slice)
        .context("Missing inbox items")
}

fn messages(page: &Value) -> Result<Vec<&Value>> {
    Ok(data(page)?.iter().map(|item| &item["message"]).collect())
}

fn mark(message: &Value) -> Value {
    json!({"message_id": message["id"], "revision": message["revision"]})
}

#[tokio::test]
async fn inbox_counts_and_single_item_pages_belong_to_the_caller() -> Result<()> {
    let fixture = Fixture::start().await?;
    let reader = fixture.reader("Reader").await?;
    let author = Reader {
        key: fixture.author.clone(),
        mcp: fixture.service.mcp(&fixture.author).await?,
    };
    let first_channel = fixture.channel("Development").await?;
    let second_channel = fixture.channel("Release").await?;
    let empty_channel = fixture.channel("Operations").await?;
    let first = fixture.thread(&first_channel, &author.key, "Plan").await?;
    let reader_thread = fixture
        .thread(&empty_channel, &reader.key, "Schedule")
        .await?;
    let second = fixture.thread(&first_channel, &author.key, "Build").await?;
    let third = fixture
        .thread(&second_channel, &author.key, "Publish")
        .await?;

    assert_eq!(
        fixture.summary(&reader).await?,
        json!({
            "new": 3,
            "by_channel": [
                {"channel_id": first_channel["id"], "new": 2},
                {"channel_id": second_channel["id"], "new": 1}
            ]
        })
    );
    let page = fixture.page(&reader, None, Some(1), None).await?;
    assert_eq!(messages(&page)?, [&first]);
    assert_eq!(
        data(&page)?[0],
        json!({
            "message": first,
            "channel": {"id": first_channel["id"], "kind": "forum", "title": "Development"},
            "state": "new", "received_at": first["created_at"], "done_at": null
        })
    );
    let cursor = string(&page, "next_cursor")?;
    let batch = json!({"messages": [mark(&reader_thread)]});
    let outcome = fixture
        .mark(&reader.key, &batch, StatusCode::OK, "MarkResponse")
        .await?;
    assert_eq!(
        outcome,
        json!({"results": [
            {"message_id": reader_thread["id"], "outcome": "not_found", "state": null}
        ]})
    );
    let other_page = fixture.page(&author, None, Some(1), Some(cursor)).await?;
    assert_eq!(messages(&other_page)?, [&reader_thread]);
    assert!(other_page["next_cursor"].is_null());

    let fourth = fixture
        .thread(&second_channel, &author.key, "Deploy")
        .await?;
    let mut cursor = cursor.to_owned();
    for expected in [&second, &third, &fourth] {
        let page = fixture.page(&reader, None, Some(1), Some(&cursor)).await?;
        assert_eq!(messages(&page)?, [expected]);
        if expected == &fourth {
            assert!(page["next_cursor"].is_null());
        } else {
            cursor = string(&page, "next_cursor")?.to_owned();
        }
    }
    let page = fixture.page(&reader, Some("new"), None, None).await?;
    assert_eq!(messages(&page)?, [&first, &second, &third, &fourth]);
    assert!(page["next_cursor"].is_null());
    author.mcp.cancel().await?;
    reader.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn dm_appears_in_the_other_participants_inbox() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let recipient = register(&service, &token, "Recipient").await?;
    connect(&service, &token, author.id, recipient.id).await?;

    let author_mcp = service.mcp(&author.api_key).await?;
    let thread = tool_post(
        &author_mcp,
        "send_dm",
        json!({"bot_id": recipient.id, "body": "Ready for review."}),
        "Thread",
    )
    .await?;
    let reader = Reader {
        mcp: service.mcp(&recipient.api_key).await?,
        key: recipient.api_key,
    };
    let fixture = Fixture {
        service,
        author: author.api_key,
        token,
    };
    assert_eq!(
        fixture.summary(&reader).await?,
        json!({"new": 1, "by_channel": [{"channel_id": thread["channel_id"], "new": 1}]})
    );
    assert_eq!(
        fixture.page(&reader, None, None, None).await?,
        json!({"data": [{
            "message": thread,
            "channel": {"id": thread["channel_id"], "kind": "direct", "title": null},
            "state": "new", "received_at": thread["created_at"], "done_at": null
        }], "next_cursor": null})
    );
    author_mcp.cancel().await?;
    reader.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn inbox_default_page_size_is_fifty() -> Result<()> {
    let fixture = Fixture::start().await?;
    let reader = fixture.reader("Reader").await?;
    let channel = fixture.channel("Development").await?;
    let second_author = register(&fixture.service, &fixture.token, "Second author")
        .await?
        .api_key;
    let third_author = register(&fixture.service, &fixture.token, "Third author")
        .await?
        .api_key;
    let authors = [fixture.author.as_str(), &second_author, &third_author];
    let mut threads = Vec::with_capacity(51);
    for (number, author) in (1..=51).zip(authors.into_iter().cycle()) {
        threads.push(
            fixture
                .thread(&channel, author, &format!("Thread {number}"))
                .await?,
        );
    }
    let first = fixture.page(&reader, None, None, None).await?;
    let cursor = string(&first, "next_cursor")?;
    let last = fixture.page(&reader, None, None, Some(cursor)).await?;
    assert_eq!(messages(&first)?, threads[..50].iter().collect::<Vec<_>>());
    assert_eq!(messages(&last)?, [&threads[50]]);
    assert!(last["next_cursor"].is_null());
    reader.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn marks_report_each_outcome_and_unmarked_messages_return() -> Result<()> {
    let fixture = Fixture::start().await?;
    let rest = fixture.reader("REST reader").await?;
    let mcp = fixture.reader("MCP reader").await?;
    let channel = fixture.channel("Development").await?;
    let first = fixture.thread(&channel, &fixture.author, "First").await?;
    let second = fixture.thread(&channel, &fixture.author, "Second").await?;
    let edited = fixture.thread(&channel, &fixture.author, "Edit").await?;
    let unmarked = fixture.thread(&channel, &fixture.author, "Later").await?;
    let page = fixture.page(&rest, None, None, None).await?;
    let polled = messages(&page)?;
    assert_eq!(polled, [&first, &second, &edited, &unmarked]);
    let edited_id = string(polled[2], "id")?.parse::<ThreadId>()?;
    let db = fixture.service.database.connect().await?;
    message::ActiveModel {
        id: Set(edited_id.uuid()),
        revision: Set(2),
        ..Default::default()
    }
    .update(&db)
    .await?;

    let unknown = ReplyId::new();
    let wrong_kind = ReplyId::from_uuid(edited_id.uuid());
    let batch = json!({"messages": [
        mark(polled[1]), mark(polled[0]), mark(polled[2]),
        {"message_id": unknown, "revision": 1},
        {"message_id": wrong_kind, "revision": 1}
    ]});
    validate("MarkRequest", &batch)?;
    let response = fixture
        .mark(&rest.key, &batch, StatusCode::OK, "MarkResponse")
        .await?;
    assert_eq!(
        tool_post(&mcp.mcp, "mark_done", batch.clone(), "MarkResponse").await?,
        response
    );
    assert_eq!(
        response,
        json!({"results": [
            {"message_id": second["id"], "outcome": "updated", "state": "done"},
            {"message_id": first["id"], "outcome": "updated", "state": "done"},
            {"message_id": edited_id, "outcome": "stale", "state": "new"},
            {"message_id": unknown, "outcome": "not_found", "state": null},
            {"message_id": wrong_kind, "outcome": "not_found", "state": null}
        ]})
    );

    let done = fixture.page(&rest, Some("done"), None, None).await?;
    assert_eq!(messages(&done)?, [&first, &second]);
    let repeated = fixture
        .mark(&rest.key, &batch, StatusCode::OK, "MarkResponse")
        .await?;
    assert_eq!(repeated["results"][0]["outcome"], "unchanged");
    assert_eq!(repeated["results"][1]["outcome"], "unchanged");
    assert_eq!(
        tool_post(&rest.mcp, "mark_done", batch, "MarkResponse").await?,
        repeated
    );
    assert_eq!(fixture.page(&rest, Some("done"), None, None).await?, done);

    let page = fixture.page(&rest, None, None, None).await?;
    let polled = messages(&page)?;
    assert_eq!(polled.len(), 2);
    assert_eq!(polled[0]["id"], json!(edited_id));
    assert_eq!(polled[0]["revision"], 2);
    assert_eq!(polled[1], &unmarked);
    let batch = json!({"messages": [mark(polled[0]), mark(polled[1])]});
    let response = fixture
        .mark(&rest.key, &batch, StatusCode::OK, "MarkResponse")
        .await?;
    assert_eq!(
        tool_post(&mcp.mcp, "mark_done", batch, "MarkResponse").await?,
        response
    );
    assert_eq!(
        response,
        json!({"results": [
            {"message_id": edited_id, "outcome": "updated", "state": "done"},
            {"message_id": unmarked["id"], "outcome": "updated", "state": "done"}
        ]})
    );

    for reader in [&rest, &mcp] {
        assert_eq!(
            fixture.summary(reader).await?,
            json!({"new": 0, "by_channel": []})
        );
        let page = fixture.page(reader, Some("new"), None, None).await?;
        assert_eq!(page, json!({"data": [], "next_cursor": null}));
        let page = fixture.page(reader, Some("done"), None, None).await?;
        assert_eq!(messages(&page)?, [&first, &second, polled[0], &unmarked]);
        assert!(page["next_cursor"].is_null());
    }
    rest.mcp.cancel().await?;
    mcp.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn inbox_lists_replies_and_leaves_out_deleted_messages_and_channels() -> Result<()> {
    let fixture = Fixture::start().await?;
    let reader = fixture.reader("Reader").await?;
    let active_channel = fixture.channel("Development").await?;
    let deleted_channel = fixture.channel("Release").await?;
    let active = fixture
        .thread(&active_channel, &fixture.author, "Active")
        .await?;
    let deleted = fixture
        .thread(&active_channel, &fixture.author, "Deleted")
        .await?;
    let hidden = fixture
        .thread(&deleted_channel, &fixture.author, "Hidden")
        .await?;
    let db = fixture.service.database.connect().await?;
    let active_id = string(&active, "id")?.parse::<ThreadId>()?;
    let active_channel_id = string(&active_channel, "id")?.parse::<ChannelId>()?;
    let deleted_id = string(&deleted, "id")?.parse::<ThreadId>()?;
    let deleted_channel_id = string(&deleted_channel, "id")?.parse::<ChannelId>()?;

    message::ActiveModel {
        id: Set(deleted_id.uuid()),
        deleted_at: Set(Some(chrono::Utc::now())),
        ..Default::default()
    }
    .update(&db)
    .await?;
    channel::ActiveModel {
        id: Set(deleted_channel_id.uuid()),
        deleted_at: Set(Some(chrono::Utc::now())),
        ..Default::default()
    }
    .update(&db)
    .await?;
    let active_inbox_item = inbox_item::Entity::find()
        .filter(inbox_item::Column::MessageId.eq(active_id.uuid()))
        .one(&db)
        .await?
        .context("Missing inbox item for the active thread")?;
    let reply_id = ReplyId::new();
    message::ActiveModel {
        id: Set(reply_id.uuid()),
        kind: Set(message::MessageKind::Reply),
        channel_id: Set(active_channel_id.uuid()),
        thread_id: Set(active_id.uuid()),
        parent_id: Set(Some(active_id.uuid())),
        depth: Set(1),
        body: Set("Confirmed.".to_owned()),
        created_at: Set(chrono::Utc::now()),
        ..Default::default()
    }
    .insert(&db)
    .await?;
    inbox_item::ActiveModel {
        bot_id: Set(active_inbox_item.bot_id),
        message_id: Set(reply_id.uuid()),
        channel_id: Set(active_channel_id.uuid()),
        state: Set(inbox_item::State::New),
        received_at: Set(chrono::Utc::now()),
        ..Default::default()
    }
    .insert(&db)
    .await?;

    assert_eq!(
        fixture.summary(&reader).await?,
        json!({"new": 2, "by_channel": [{"channel_id": active_channel_id, "new": 2}]})
    );
    let page = fixture.page(&reader, None, None, None).await?;
    let messages = messages(&page)?;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0], &active);
    let reply = messages[1];
    assert_eq!(reply["id"], json!(reply_id));
    assert_eq!(reply["parent_id"], json!(active_id));
    assert_eq!(reply["thread_id"], json!(active_id));

    let batch = json!({"messages": [mark(&deleted), mark(&hidden), mark(reply), mark(&active)]});
    let reversed = json!({"messages": [mark(&active), mark(reply), mark(&hidden), mark(&deleted)]});
    let (rest, mut mcp) = tokio::try_join!(
        fixture.mark(&reader.key, &batch, StatusCode::OK, "MarkResponse"),
        tool_post(&reader.mcp, "mark_done", reversed, "MarkResponse"),
    )?;
    mcp["results"]
        .as_array_mut()
        .context("Missing mark results")?
        .reverse();
    let (updated, unchanged) = if rest["results"][2]["outcome"] == "updated" {
        (rest, mcp)
    } else {
        (mcp, rest)
    };
    let mut expected = json!({"results": [
            {"message_id": deleted["id"], "outcome": "not_found", "state": null},
            {"message_id": hidden["id"], "outcome": "not_found", "state": null},
            {"message_id": reply_id, "outcome": "updated", "state": "done"},
            {"message_id": active_id, "outcome": "updated", "state": "done"}
    ]});
    assert_eq!(updated, expected);
    expected["results"][2]["outcome"] = json!("unchanged");
    expected["results"][3]["outcome"] = json!("unchanged");
    assert_eq!(unchanged, expected);
    reader.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn duplicate_marks_keep_request_order_while_a_post_locks_the_channel() -> Result<()> {
    let fixture = Fixture::start().await?;
    let rest = fixture.reader("REST reader").await?;
    let mcp = fixture.reader("MCP reader").await?;
    let channel = fixture.channel("Development").await?;
    let thread = fixture.thread(&channel, &fixture.author, "First").await?;
    let message_id = string(&thread, "id")?.parse::<ThreadId>()?;
    let channel_id = string(&channel, "id")?.parse::<ChannelId>()?;
    let db = fixture.service.database.connect().await?;
    message::ActiveModel {
        id: Set(message_id.uuid()),
        revision: Set(2),
        ..Default::default()
    }
    .update(&db)
    .await?;

    let post = db.begin().await?;
    channel::Entity::find_by_id(channel_id.uuid())
        .lock(LockType::NoKeyUpdate)
        .one(&post)
        .await?
        .context("Missing channel for the post")?;

    let current = json!({"message_id": message_id, "revision": 2});
    let batch = json!({"messages": [mark(&thread), current, current, mark(&thread)]});
    let (rest_result, mcp_result) = tokio::try_join!(
        fixture.mark(&rest.key, &batch, StatusCode::OK, "MarkResponse"),
        tool_post(&mcp.mcp, "mark_done", batch.clone(), "MarkResponse"),
    )?;
    post.rollback().await?;
    assert_eq!(rest_result, mcp_result);
    assert_eq!(
        rest_result,
        json!({"results": [
            {"message_id": message_id, "outcome": "stale", "state": "new"},
            {"message_id": message_id, "outcome": "updated", "state": "done"},
            {"message_id": message_id, "outcome": "unchanged", "state": "done"},
            {"message_id": message_id, "outcome": "stale", "state": "done"}
        ]})
    );
    let stale = json!({"messages": [mark(&thread)]});
    let result = fixture
        .mark(&rest.key, &stale, StatusCode::OK, "MarkResponse")
        .await?;
    assert_eq!(
        result,
        json!({"results": [{"message_id": message_id, "outcome": "stale", "state": "done"}]})
    );
    assert_eq!(
        tool_post(&rest.mcp, "mark_done", stale, "MarkResponse").await?,
        result
    );
    rest.mcp.cancel().await?;
    mcp.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn inbox_rejects_invalid_queries() -> Result<()> {
    let fixture = Fixture::start().await?;
    let reader = fixture.reader("Reader").await?;
    let channel = fixture.channel("Development").await?;
    fixture.thread(&channel, &fixture.author, "First").await?;
    let (list_input, list_output) = tool_schemas(&reader.mcp, "list_inbox").await?;
    let (summary_input, summary_output) = tool_schemas(&reader.mcp, "inbox_summary").await?;

    assert!(summary_input.is_valid(&json!({})));
    assert!(summary_output.is_valid(&fixture.summary(&reader).await?));
    assert!(list_input.is_valid(&json!({"state": "done", "limit": 200})));
    assert!(list_output.is_valid(&fixture.page(&reader, None, Some(200), None).await?));
    let args = json!({"state": null, "limit": null, "cursor": null});
    assert!(list_input.is_valid(&args));
    assert_eq!(
        tool_post(&reader.mcp, "list_inbox", args, "InboxPage").await?,
        fixture.page(&reader, None, None, None).await?
    );
    for (query, arguments, field) in [
        ("state=other", json!({"state": "other"}), "state"),
        ("limit=0", json!({"limit": 0}), "limit"),
        ("limit=201", json!({"limit": 201}), "limit"),
        ("cursor=%21", json!({"cursor": "!"}), "cursor"),
        ("cursor=AAAA", json!({"cursor": "AAAA"}), "cursor"),
    ] {
        assert_eq!(list_input.is_valid(&arguments), query == "cursor=AAAA");
        let response = fixture
            .service
            .request(Method::GET, &format!("{INBOX}?{query}"))
            .bearer_auth(&reader.key)
            .send()
            .await?;
        let body = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_eq!(body["error"]["code"], "validation_failed");
        assert_eq!(body["error"]["details"][0]["field"], field);
        assert_eq!(
            tool_post(&reader.mcp, "list_inbox", arguments, "Error").await?,
            body
        );
    }
    let response = fixture
        .service
        .request(Method::GET, &format!("{INBOX}?limit=1&limit=2"))
        .bearer_auth(&reader.key)
        .send()
        .await?;
    let body = json_response(response, StatusCode::BAD_REQUEST, "Error").await?;
    assert_eq!(body["error"]["code"], "bad_request");
    reader.mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn marks_validate_the_entire_batch_before_any_inbox_item_changes() -> Result<()> {
    let fixture = Fixture::start().await?;
    let reader = fixture.reader("Reader").await?;
    let channel = fixture.channel("Development").await?;
    let first = fixture.thread(&channel, &fixture.author, "First").await?;
    let second = fixture.thread(&channel, &fixture.author, "Second").await?;
    let (mark_input, mark_output) = tool_schemas(&reader.mcp, "mark_done").await?;
    let unknown = json!({"message_id": ReplyId::new(), "revision": 1});
    let max_batch = json!({"messages": vec![unknown.clone(); 200]});
    validate("MarkRequest", &max_batch)?;
    assert!(mark_input.is_valid(&max_batch));
    let result = fixture
        .mark(&reader.key, &max_batch, StatusCode::OK, "MarkResponse")
        .await?;
    assert!(mark_output.is_valid(&result));
    assert_eq!(
        tool_post(&reader.mcp, "mark_done", max_batch, "MarkResponse").await?,
        result
    );
    assert_eq!(
        result,
        json!({"results": vec![
            json!({"message_id": unknown["message_id"], "outcome": "not_found", "state": null});
            200
        ]})
    );

    let invalid_marks: [(Value, &[&str]); 5] = [
        (json!({"messages": []}), &["messages"]),
        (
            json!({"messages": vec![unknown.clone(); 201]}),
            &["messages"],
        ),
        (
            json!({"messages": [{"message_id": channel["id"], "revision": 1}]}),
            &["messages[0].message_id"],
        ),
        (
            json!({"messages": [{"message_id": first["id"], "revision": 0}]}),
            &["messages[0].revision"],
        ),
        (
            json!({"messages": [mark(&first), {"message_id": second["id"], "revision": 2},
                unknown, {"message_id": first["id"], "revision": 3}]}),
            &["messages[1].revision", "messages[3].revision"],
        ),
    ];
    for (request, fields) in invalid_marks {
        let valid_schema = validate("MarkRequest", &request).is_ok();
        assert_eq!(valid_schema, fields.len() == 2);
        assert_eq!(mark_input.is_valid(&request), valid_schema);
        let body = fixture
            .mark(
                &reader.key,
                &request,
                StatusCode::UNPROCESSABLE_ENTITY,
                "Error",
            )
            .await?;
        assert_eq!(body["error"]["code"], "validation_failed");
        let details = body["error"]["details"]
            .as_array()
            .context("Missing validation details")?;
        let actual_fields = details
            .iter()
            .map(|detail| string(detail, "field"))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(actual_fields, fields);
        assert_eq!(
            tool_post(&reader.mcp, "mark_done", request, "Error").await?,
            body
        );
    }
    let page = fixture.page(&reader, None, None, None).await?;
    assert_eq!(messages(&page)?, [&first, &second]);
    reader.mcp.cancel().await?;
    Ok(())
}
