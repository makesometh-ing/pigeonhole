//! Cursor walks with inserts between pages.

use anyhow::{Context, Result};
use pigeonhole_domain::{ChannelId, ThreadId};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use crate::common::{connect, rest_post};

use super::{
    CHANNELS, DMS, McpClient, RegisteredBot, THREADS, TestService, forum, json_response, register,
    reply, string, thread, tool_post, tool_schemas,
};

struct Listing<'a> {
    service: &'a TestService,
    reader: &'a RegisteredBot,
    mcp: &'a McpClient,
    path: &'a str,
    tool: &'static str,
    schema: &'static str,
    query: &'a [(&'a str, &'a str)],
    arguments: Value,
}

impl Listing<'_> {
    async fn page(&self, limit: Option<usize>, cursor: Option<&str>) -> Result<Value> {
        let response = self
            .service
            .request(Method::GET, self.path)
            .bearer_auth(&self.reader.api_key)
            .query(self.query)
            .query(
                &limit
                    .map(|value| ("limit", value))
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
            .query(
                &cursor
                    .map(|value| ("cursor", value))
                    .into_iter()
                    .collect::<Vec<_>>(),
            )
            .send()
            .await?;
        let page = json_response(response, StatusCode::OK, self.schema).await?;
        let mut arguments = self.arguments.clone();
        if let Some(limit) = limit {
            arguments["limit"] = json!(limit);
        }
        if let Some(cursor) = cursor {
            arguments["cursor"] = json!(cursor);
        }
        assert_eq!(
            tool_post(self.mcp, self.tool, arguments, self.schema).await?,
            page
        );
        Ok(page)
    }

    async fn first_pages(&self) -> Result<(Value, Value)> {
        let single = self.page(Some(1), None).await?;
        let default = self.page(None, None).await?;
        assert_eq!(data(&single)?.len(), 1);
        assert_eq!(data(&default)?.len(), 50);
        for page in [&single, &default] {
            assert!(page["next_cursor"].is_string());
        }
        let (input, output) = tool_schemas(self.mcp, self.tool).await?;
        assert!(input.is_valid(&self.arguments));
        let mut arguments = self.arguments.clone();
        arguments["limit"] = json!(1);
        arguments["cursor"] = single["next_cursor"].clone();
        assert!(input.is_valid(&arguments));
        arguments["limit"] = json!(0);
        assert!(!input.is_valid(&arguments));
        assert!(output.is_valid(&default));
        Ok((single, default))
    }

    async fn assert_walk(
        &self,
        mut page: Value,
        limit: Option<usize>,
        expected: &[String],
    ) -> Result<()> {
        let mut seen = Vec::new();
        loop {
            let rows = data(&page)?;
            assert!(rows.len() <= limit.unwrap_or(50));
            for row in rows {
                seen.push(string(row, "id")?.to_owned());
            }
            let Some(cursor) = page["next_cursor"].as_str() else {
                break;
            };
            assert_ne!(rows, &[] as &[Value]);
            assert!(seen.len() < expected.len(), "Cursor returned an extra page");
            page = self.page(limit, Some(cursor)).await?;
        }
        assert_eq!(seen, expected);
        Ok(())
    }
}

fn data(page: &Value) -> Result<&[Value]> {
    page["data"]
        .as_array()
        .map(Vec::as_slice)
        .context("Missing page data")
}

#[tokio::test]
async fn list_queries_validate_pagination_before_access() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let mcp = service.mcp(&reader.api_key).await?;
    let channel_id = ChannelId::new();
    let thread_id = ThreadId::new();
    for (path, tool, arguments) in [
        (
            format!("{CHANNELS}/{channel_id}/threads"),
            "list_threads",
            json!({"channel_id": channel_id}),
        ),
        (
            format!("{THREADS}/{thread_id}/replies"),
            "list_replies",
            json!({"thread_id": thread_id}),
        ),
    ] {
        for (field, query, argument) in [
            ("limit", "0", json!(0)),
            ("cursor", "invalid", json!("invalid")),
        ] {
            let response = service
                .request(Method::GET, &path)
                .bearer_auth(&reader.api_key)
                .query(&[(field, query)])
                .send()
                .await?;
            let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
            assert_eq!(error["error"]["code"], "validation_failed");
            assert_eq!(error["error"]["details"][0]["field"], field);
            let mut arguments = arguments.clone();
            arguments[field] = argument;
            assert_eq!(tool_post(&mcp, tool, arguments, "Error").await?, error);
        }
    }
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channels_page_newest_first_with_inserts() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let author = register(&service, &token, "Author").await?;
    let mcp = service.mcp(&reader.api_key).await?;
    let listing = Listing {
        service: &service,
        reader: &reader,
        mcp: &mcp,
        path: CHANNELS,
        tool: "list_channels",
        schema: "ChannelPage",
        query: &[("kind", "forum")],
        arguments: json!({"kind": "forum"}),
    };
    let mut expected = Vec::new();
    for _ in 0..52 {
        let row = forum(&service, &author).await?;
        expected.push(string(&row, "id")?.to_owned());
    }
    expected.reverse();
    let (single, default) = listing.first_pages().await?;
    let inserted = forum(&service, &author).await?;
    listing.assert_walk(single, Some(1), &expected).await?;
    listing.assert_walk(default, None, &expected).await?;
    expected.insert(0, string(&inserted, "id")?.to_owned());
    listing
        .assert_walk(listing.page(None, None).await?, None, &expected)
        .await?;
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn direct_channels_page_newest_first_and_filter_forum_channels() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let writer = register(&service, &token, "Writer").await?;
    let forum = forum(&service, &reader).await?;
    let mcp = service.mcp(&reader.api_key).await?;
    let listing = Listing {
        service: &service,
        reader: &reader,
        mcp: &mcp,
        path: CHANNELS,
        tool: "list_dms",
        schema: "ChannelPage",
        query: &[("kind", "direct")],
        arguments: json!({}),
    };
    let all_channels = Listing {
        tool: "list_channels",
        query: &[],
        arguments: json!({}),
        ..listing
    };
    let mut expected = Vec::new();
    for index in 0..51 {
        let participant = register(&service, &token, &format!("Participant {index}")).await?;
        connect(&service, &token, participant.id, reader.id).await?;
        let row = rest_post(
            &service,
            &participant.api_key,
            DMS,
            &json!({"bot_id": reader.id}),
            StatusCode::CREATED,
            "Channel",
        )
        .await?;
        expected.push(string(&row, "id")?.to_owned());
    }
    expected.reverse();
    let (single, default) = listing.first_pages().await?;
    let first_channel = all_channels.page(Some(1), None).await?;
    connect(&service, &token, writer.id, reader.id).await?;
    let inserted = rest_post(
        &service,
        &writer.api_key,
        DMS,
        &json!({"bot_id": reader.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    listing.assert_walk(single, Some(1), &expected).await?;
    listing.assert_walk(default, None, &expected).await?;
    let mut all_expected = expected.clone();
    all_expected.push(string(&forum, "id")?.to_owned());
    all_channels
        .assert_walk(first_channel, Some(1), &all_expected)
        .await?;
    expected.insert(0, string(&inserted, "id")?.to_owned());
    listing
        .assert_walk(listing.page(None, None).await?, None, &expected)
        .await?;
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn threads_page_newest_first_with_inserts() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let author = register(&service, &token, "Author").await?;
    let forum = forum(&service, &author).await?;
    let channel_id = string(&forum, "id")?;
    let mcp = service.mcp(&reader.api_key).await?;
    let listing = Listing {
        service: &service,
        reader: &reader,
        mcp: &mcp,
        path: &format!("{CHANNELS}/{channel_id}/threads"),
        tool: "list_threads",
        schema: "ThreadPage",
        query: &[],
        arguments: json!({"channel_id": channel_id}),
    };
    let mut expected = Vec::new();
    for _ in 0..52 {
        let row = thread(&service, &author, channel_id).await?;
        expected.push(string(&row, "id")?.to_owned());
    }
    expected.reverse();
    let (single, default) = listing.first_pages().await?;
    let inserted = thread(&service, &author, channel_id).await?;
    listing.assert_walk(single, Some(1), &expected).await?;
    listing.assert_walk(default, None, &expected).await?;
    expected.insert(0, string(&inserted, "id")?.to_owned());
    listing
        .assert_walk(listing.page(None, None).await?, None, &expected)
        .await?;
    mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn replies_page_oldest_first_with_inserts_and_a_parent_filter() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let author = register(&service, &token, "Author").await?;
    let forum = forum(&service, &author).await?;
    let root = thread(&service, &author, string(&forum, "id")?).await?;
    let thread_id = string(&root, "id")?;
    let mcp = service.mcp(&reader.api_key).await?;
    let listing = Listing {
        service: &service,
        reader: &reader,
        mcp: &mcp,
        path: &format!("{THREADS}/{thread_id}/replies"),
        tool: "list_replies",
        schema: "ReplyPage",
        query: &[("parent_id", thread_id)],
        arguments: json!({"thread_id": thread_id, "parent_id": thread_id}),
    };
    let whole_thread = Listing {
        query: &[],
        arguments: json!({"thread_id": thread_id}),
        ..listing
    };
    let request = json!({"body": "Confirmed."});
    let mut expected = Vec::new();
    for _ in 0..52 {
        let row = reply(&service, &author, thread_id, &request).await?;
        expected.push(string(&row, "id")?.to_owned());
    }
    let parent_id = expected[0].clone();
    let child = reply(
        &service,
        &author,
        thread_id,
        &json!({"parent_id": parent_id, "body": "Nested"}),
    )
    .await?;
    let (single, default) = listing.first_pages().await?;
    let first_reply = whole_thread.page(Some(1), None).await?;
    let inserted = reply(&service, &author, thread_id, &request).await?;
    expected.push(string(&inserted, "id")?.to_owned());
    listing.assert_walk(single, Some(1), &expected).await?;
    listing.assert_walk(default, None, &expected).await?;
    listing
        .assert_walk(listing.page(None, None).await?, None, &expected)
        .await?;

    let nested = Listing {
        query: &[("parent_id", &parent_id)],
        arguments: json!({"thread_id": thread_id, "parent_id": parent_id}),
        ..listing
    };
    assert_eq!(
        nested.page(None, None).await?,
        json!({"data": [child], "next_cursor": null})
    );
    expected.insert(52, string(&child, "id")?.to_owned());
    whole_thread
        .assert_walk(first_reply, Some(1), &expected)
        .await?;
    whole_thread
        .assert_walk(whole_thread.page(None, None).await?, None, &expected)
        .await?;
    mcp.cancel().await?;
    Ok(())
}
