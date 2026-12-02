use anyhow::{Context, Result};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::messages::{post_reply, post_thread};
use super::{AdminApi, BOTS, CHANNELS, THREADS, ids, json_response, no_content, string};
use crate::common::{RegisteredBot, TestService};

struct Listing {
    path: String,
    schema: &'static str,
    id: &'static str,
    newest_first: bool,
}

impl Listing {
    async fn page(
        &self,
        api: &AdminApi<'_>,
        limit: Option<usize>,
        cursor: Option<&str>,
    ) -> Result<Value> {
        let mut request = api.request(Method::GET, &self.path);
        if let Some(limit) = limit {
            request = request.query(&[("limit", limit)]);
        }
        if let Some(cursor) = cursor {
            request = request.query(&[("cursor", cursor)]);
        }
        json_response(request.send().await?, StatusCode::OK, self.schema).await
    }

    async fn check(
        &self,
        api: &AdminApi<'_>,
        mut expected: Vec<String>,
        mut insert: impl AsyncFnMut() -> Result<String>,
    ) -> Result<()> {
        assert!(expected.len() > 50);
        for limit in [Some(1), None] {
            let first = self.page(api, limit, None).await?;
            let mut seen = ids(&first, self.id)?;
            assert_eq!(seen.len(), limit.unwrap_or(50));
            let mut cursor = string(&first, "next_cursor")?.to_owned();

            let inserted = insert().await?;
            if self.newest_first {
                expected.insert(0, inserted.clone());
            } else {
                expected.push(inserted.clone());
            }
            loop {
                let page = self.page(api, limit, Some(&cursor)).await?;
                let page_ids = ids(&page, self.id)?;
                assert!((1..=limit.unwrap_or(50)).contains(&page_ids.len()));
                seen.extend(page_ids);
                let Some(next) = page["next_cursor"].as_str() else {
                    break;
                };
                assert!(seen.len() < expected.len(), "{}", self.path);
                next.clone_into(&mut cursor);
            }
            let expected_during_walk = if self.newest_first {
                &expected[1..]
            } else {
                expected.as_slice()
            };
            assert_eq!(seen, expected_during_walk, "{}", self.path);
        }
        let fresh = self.page(api, Some(200), None).await?;
        assert_eq!(ids(&fresh, self.id)?, expected, "{}", self.path);
        assert_eq!(fresh["next_cursor"], Value::Null);
        Ok(())
    }
}

#[tokio::test]
async fn channels_paginate_with_inserts_between_pages() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let admin = api.bot("Channel admin").await?;
    let insert = async || {
        let channel = api
            .create_channel(json!({"title": "Build", "admin_ids": [admin.id]}))
            .await?;
        Ok(string(&channel, "id")?.to_owned())
    };
    let mut expected = Vec::with_capacity(53);
    for _ in 0..51 {
        expected.push(insert().await?);
    }
    expected.sort_unstable_by(|first, second| second.cmp(first));
    Listing {
        path: format!(
            "{CHANNELS}?kind=forum&bot_id={}&include_deleted=true",
            admin.id
        ),
        schema: "ChannelPage",
        id: "/id",
        newest_first: true,
    }
    .check(&api, expected, insert)
    .await
}

#[tokio::test]
async fn channel_admins_audience_and_unfollows_paginate_with_inserts_between_pages() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let owner = api.bot("Channel admin").await?;
    let mut bots = Vec::with_capacity(53);
    for index in 0..53 {
        bots.push(api.bot(&format!("Bot {index}")).await?);
    }
    let channel = api
        .create_channel(json!({"title": "Build", "admin_ids": [owner.id]}))
        .await?;
    let channel_id = string(&channel, "id")?;
    let path = format!("{CHANNELS}/{channel_id}");

    let add_admin = async |bot: &RegisteredBot| {
        let route = format!("{path}/admins/{}", bot.id);
        let response = api.request(Method::PUT, &route).send().await?;
        let role = json_response(response, StatusCode::CREATED, "ChannelAdmin").await?;
        Ok(string(&role["bot"], "id")?.to_owned())
    };
    let mut expected = vec![owner.id.to_string()];
    for bot in &bots[..51] {
        expected.push(add_admin(bot).await?);
    }
    let mut next = bots[51..].iter();
    Listing {
        path: format!("{path}/admins"),
        schema: "ChannelAdminPage",
        id: "/bot/id",
        newest_first: false,
    }
    .check(&api, expected, async || {
        add_admin(next.next().context("Missing channel admin")?).await
    })
    .await?;

    let audience = format!("{path}/audience");
    let set_audience = async |end: usize| {
        let bot_ids: Vec<_> = bots[..end].iter().map(|bot| bot.id).collect();
        let response = api
            .request(Method::PUT, &audience)
            .json(&json!({"kind": "list", "bot_ids": bot_ids}))
            .send()
            .await?;
        json_response(response, StatusCode::OK, "Channel").await?;
        Ok(bots[end - 1].id.to_string())
    };
    set_audience(51).await?;
    let mut expected: Vec<_> = bots[..51].iter().map(|bot| bot.id.to_string()).collect();
    expected.sort_unstable();
    let mut end = 51;
    Listing {
        path: audience.clone(),
        schema: "BotPage",
        id: "/id",
        newest_first: false,
    }
    .check(&api, expected, async || {
        end += 1;
        set_audience(end).await
    })
    .await?;

    let follow = format!("/api/v1/public/channels/{channel_id}/follow");
    let unfollow = async |bot: &RegisteredBot| {
        no_content(
            service
                .request(Method::DELETE, &follow)
                .bearer_auth(&bot.api_key),
        )
        .await?;
        Ok(bot.id.to_string())
    };
    let mut expected = Vec::with_capacity(53);
    for bot in &bots[..51] {
        expected.push(unfollow(bot).await?);
    }
    let mut next = bots[51..].iter();
    Listing {
        path: format!("{path}/unfollows"),
        schema: "BotPage",
        id: "/id",
        newest_first: false,
    }
    .check(&api, expected, async || {
        unfollow(next.next().context("Missing bot to unfollow")?).await
    })
    .await
}

#[tokio::test]
async fn threads_replies_and_inbox_paginate_with_inserts_between_pages() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let author = api.bot("Author").await?;
    let reader = api.bot("Reader").await?;
    let channel = api
        .create_channel(json!({"title": "Build", "admin_ids": [author.id]}))
        .await?;
    let channel_id = string(&channel, "id")?;
    let root = post_thread(&service, &author, channel_id).await?;
    let root_id = string(&root, "id")?;
    let insert_thread = async || {
        let thread = post_thread(&service, &author, channel_id).await?;
        Ok(string(&thread, "id")?.to_owned())
    };
    let mut threads = vec![root_id.to_owned()];
    for _ in 0..51 {
        threads.push(insert_thread().await?);
    }
    threads.sort_unstable_by(|first, second| second.cmp(first));
    let threads_path = format!("{CHANNELS}/{channel_id}/threads");
    Listing {
        path: format!("{threads_path}?include_deleted=true"),
        schema: "ThreadPage",
        id: "/id",
        newest_first: true,
    }
    .check(&api, threads, insert_thread)
    .await?;

    let insert_reply = async || {
        let reply = post_reply(
            &service,
            &author,
            root_id,
            json!({"body": "Reply for pagination."}),
        )
        .await?;
        Ok(string(&reply, "id")?.to_owned())
    };
    let mut replies = Vec::with_capacity(53);
    for _ in 0..51 {
        replies.push(insert_reply().await?);
    }
    replies.sort_unstable();
    let replies_path = format!("{THREADS}/{root_id}/replies");
    Listing {
        path: format!("{replies_path}?include_deleted=true&parent_id={root_id}"),
        schema: "ReplyPage",
        id: "/id",
        newest_first: false,
    }
    .check(&api, replies, insert_reply)
    .await?;

    let mut expected = ids(
        &api.get(&format!("{threads_path}?limit=200"), "ThreadPage")
            .await?,
        "/id",
    )?;
    expected.extend(ids(
        &api.get(&format!("{replies_path}?limit=200"), "ReplyPage")
            .await?,
        "/id",
    )?);
    expected.sort_by(|first, second| {
        first
            .split_once('_')
            .map(|(_, id)| id)
            .cmp(&second.split_once('_').map(|(_, id)| id))
    });
    Listing {
        path: format!("{BOTS}/{}/inbox", reader.id),
        schema: "InboxPage",
        id: "/message/id",
        newest_first: false,
    }
    .check(&api, expected, insert_reply)
    .await
}
