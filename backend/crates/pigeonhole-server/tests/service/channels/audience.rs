use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::channel;
use reqwest::{Method, StatusCode};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use sea_orm::{EntityTrait, QuerySelect, TransactionTrait, sea_query::LockType};
use serde_json::{Value, json};

use super::{CHANNELS, assert_validation, fields_except, threads};
use crate::common::{
    DMS, RegisteredBot, TestService, backend_pid, connect, json_response, register, rest_post,
    string, tool_post, tool_schemas, validate, wait_for_blocked_request, wait_for_blocked_requests,
};

const INBOX: &str = "/api/v1/public/inbox";

#[tokio::test]
async fn audience_controls_access_to_new_channels() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let second_admin = register(&service, &token, "Second channel admin").await?;
    let admin_mcp = service.mcp(&admin.api_key).await?;
    let reader_mcp = service.mcp(&reader.api_key).await?;

    let public = create(&service, &admin, &json!({"title": "Public notes"})).await?;
    assert_eq!(public["audience"], "everyone");
    let public_id = string(&public, "id")?;
    assert_eq!(
        audience_page(&service, &reader, &reader_mcp, public_id, None, None).await?,
        json!({"data": [], "next_cursor": null})
    );
    let newcomer = register(&service, &token, "New bot").await?;
    for bot in [&reader, &newcomer] {
        get(
            &service,
            bot,
            &format!("{CHANNELS}/{public_id}"),
            StatusCode::OK,
            "Channel",
        )
        .await?;
        post_thread(&service, bot, public_id, StatusCode::CREATED, "Thread").await?;
    }

    let request = json!({
        "title": "Private notes",
        "audience": {"kind": "list", "bot_ids": [reader.id]},
        "admin_ids": [second_admin.id]
    });
    validate("CreateChannelRequest", &request)?;
    let (input, output) = tool_schemas(&admin_mcp, "create_channel").await?;
    assert!(input.is_valid(&request));
    let rest = create(&service, &admin, &request).await?;
    let mcp = tool_post(&admin_mcp, "create_channel", request, "Channel").await?;
    assert!(output.is_valid(&mcp));
    assert_eq!(
        fields_except(&rest, &["id", "created_at", "updated_at"])?,
        fields_except(&mcp, &["id", "created_at", "updated_at"])?
    );
    for forum in [rest, mcp] {
        assert_eq!(forum["audience"], "list");
        let id = string(&forum, "id")?;
        let path = format!("{CHANNELS}/{id}");
        let list = audience_page(&service, &reader, &reader_mcp, id, None, None).await?;
        assert_eq!(page_ids(&list)?, vec![reader.id]);

        let read = get(&service, &reader, &path, StatusCode::OK, "Channel").await?;
        assert_eq!(read["is_admin"], false);
        let read = get(&service, &second_admin, &path, StatusCode::OK, "Channel").await?;
        assert_eq!(read["is_admin"], true);
        let error = get(&service, &newcomer, &path, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");
        let error = post_thread(&service, &newcomer, id, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");

        let thread = post_thread(&service, &reader, id, StatusCode::CREATED, "Thread").await?;
        for bot in [&admin, &second_admin] {
            let inbox = get(&service, bot, INBOX, StatusCode::OK, "InboxPage").await?;
            assert!(
                inbox["data"]
                    .as_array()
                    .context("Missing inbox items")?
                    .iter()
                    .any(|item| item["message"]["id"] == thread["id"])
            );
        }
        let inbox = get(&service, &newcomer, INBOX, StatusCode::OK, "InboxPage").await?;
        let items = inbox["data"].as_array().context("Missing inbox items")?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["channel"]["id"], public_id);
    }
    reader_mcp.cancel().await?;
    admin_mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn changing_audience_removes_messages_from_the_bots_inbox() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let removed = register(&service, &token, "Bot removed from the audience").await?;
    let retained = register(&service, &token, "Bot kept in the audience").await?;
    let admin_mcp = service.mcp(&admin.api_key).await?;
    let removed_mcp = service.mcp(&removed.api_key).await?;
    let forum = create(
        &service,
        &admin,
        &json!({
            "title": "Notes", "audience": {"kind": "list", "bot_ids": [removed.id, retained.id]}
        }),
    )
    .await?;
    let id = string(&forum, "id")?;
    let first = post_thread(&service, &admin, id, StatusCode::CREATED, "Thread").await?;
    let second = post_thread(&service, &admin, id, StatusCode::CREATED, "Thread").await?;
    let inbox = get(&service, &removed, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox["data"][0]["message"], first);
    assert_eq!(inbox["data"][1]["message"], second);
    let mark = json!({"messages": [{"message_id": first["id"], "revision": first["revision"]}]});
    let marked = mark_done(&service, &removed, &mark).await?;
    assert_eq!(marked["results"][0]["outcome"], "updated");
    let summary = inbox_summary(&service, &removed).await?;
    assert_eq!(
        summary,
        json!({"new": 1, "by_channel": [{"channel_id": id, "new": 1}]})
    );

    let setting = json!({"kind": "list", "bot_ids": [retained.id]});
    set_with_parity(&service, &admin, &admin_mcp, id, &setting).await?;
    for path in [
        format!("{CHANNELS}/{id}"),
        audience_path(id),
        format!("/api/v1/public/threads/{}", string(&first, "id")?),
    ] {
        let error = get(&service, &removed, &path, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");
    }
    for path in [INBOX.to_owned(), format!("{INBOX}?state=done")] {
        let inbox = get(&service, &removed, &path, StatusCode::OK, "InboxPage").await?;
        assert_eq!(inbox, json!({"data": [], "next_cursor": null}));
    }
    let summary = inbox_summary(&service, &removed).await?;
    assert_eq!(summary, json!({"new": 0, "by_channel": []}));
    let marked = mark_done(&service, &removed, &mark).await?;
    assert_eq!(marked["results"][0]["outcome"], "not_found");
    assert_eq!(
        tool_post(&removed_mcp, "mark_done", mark, "MarkResponse").await?,
        marked
    );
    let kept = get(&service, &retained, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(kept["data"][0]["message"], first);
    assert_eq!(kept["data"][1]["message"], second);

    let public = put(
        &service,
        &admin,
        id,
        &json!({"kind": "everyone"}),
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(public["audience"], "everyone");
    assert_eq!(
        audience_page(&service, &removed, &removed_mcp, id, None, None).await?,
        json!({"data": [], "next_cursor": null})
    );
    let thread = get(
        &service,
        &removed,
        &format!("/api/v1/public/threads/{}", string(&first, "id")?),
        StatusCode::OK,
        "Thread",
    )
    .await?;
    assert_eq!(thread, first);
    let inbox = get(&service, &removed, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox, json!({"data": [], "next_cursor": null}));
    removed_mcp.cancel().await?;
    admin_mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn audience_requests_check_access_channel_kind_and_ids() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let outsider = register(&service, &token, "Other bot").await?;
    let forum = create(
        &service,
        &admin,
        &json!({
            "title": "Notes", "audience": {"kind": "list", "bot_ids": [reader.id]}
        }),
    )
    .await?;
    let id = string(&forum, "id")?;
    connect(&service, &token, admin.id, reader.id).await?;
    let direct = rest_post(
        &service,
        &admin.api_key,
        DMS,
        &json!({"bot_id": reader.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;

    for (bot, channel_id, status, code) in [
        (&reader, id, StatusCode::FORBIDDEN, "forbidden"),
        (&outsider, id, StatusCode::NOT_FOUND, "not_found"),
        (
            &admin,
            string(&direct, "id")?,
            StatusCode::FORBIDDEN,
            "direct_channel",
        ),
        (
            &admin,
            &reader.id.to_string(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        ),
    ] {
        let client = service.mcp(&bot.api_key).await?;
        let setting = json!({"kind": "everyone"});
        let error = put(&service, bot, channel_id, &setting, status, "Error").await?;
        assert_eq!(error["error"]["code"], code);
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            assert_validation(&error, &["channel_id"])?;
        }
        assert_eq!(
            tool_post(
                &client,
                "set_channel_audience",
                setting_arguments(channel_id, &setting),
                "Error"
            )
            .await?,
            error
        );
        if bot.id != reader.id {
            let error = get(&service, bot, &audience_path(channel_id), status, "Error").await?;
            assert_eq!(error["error"]["code"], code);
            if status == StatusCode::UNPROCESSABLE_ENTITY {
                assert_validation(&error, &["channel_id"])?;
            }
            assert_eq!(
                tool_post(
                    &client,
                    "get_channel_audience",
                    json!({"channel_id": channel_id}),
                    "Error"
                )
                .await?,
                error
            );
        }
        client.cancel().await?;
    }

    Ok(())
}

#[tokio::test]
async fn audience_lists_require_unique_registered_bot_ids() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let forum = create(
        &service,
        &admin,
        &json!({"title": "Notes", "audience": {"kind": "list", "bot_ids": [reader.id]}}),
    )
    .await?;
    let id = string(&forum, "id")?;
    let client = service.mcp(&admin.api_key).await?;
    let oversized: Vec<_> = (0..1001).map(|_| BotId::new()).collect();
    for (bot_ids, field, problem) in [
        (
            json!(oversized),
            "bot_ids",
            "At most 1,000 bot ids can be provided.",
        ),
        (
            json!([reader.id, reader.id]),
            "bot_ids",
            "Bot ids must be unique.",
        ),
        (
            json!([forum["id"]]),
            "bot_ids[0]",
            "Must be a TypeID with the bot prefix.",
        ),
    ] {
        let setting = json!({"kind": "list", "bot_ids": bot_ids});
        let request = json!({"title": "Notes", "audience": setting});
        let error = put(
            &service,
            &admin,
            id,
            &setting,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_validation(&error, &[field])?;
        assert_eq!(error["error"]["details"][0]["problem"], problem);
        assert_eq!(
            tool_post(
                &client,
                "set_channel_audience",
                setting_arguments(id, &setting),
                "Error"
            )
            .await?,
            error
        );
        let error = rest_post(
            &service,
            &admin.api_key,
            CHANNELS,
            &request,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_validation(&error, &[&format!("audience.{field}")])?;
        assert_eq!(error["error"]["details"][0]["problem"], problem);
        assert_eq!(
            tool_post(&client, "create_channel", request, "Error").await?,
            error
        );
    }
    let (input, _) = tool_schemas(&client, "set_channel_audience").await?;
    for setting in [
        json!({"kind": "list"}),
        json!({"kind": "everyone", "bot_ids": [reader.id]}),
    ] {
        let arguments = setting_arguments(id, &setting);
        assert!(input.is_valid(&arguments));
        let error = put(
            &service,
            &admin,
            id,
            &setting,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Error",
        )
        .await?;
        assert_eq!(error["error"]["code"], "validation_failed");
        assert_eq!(
            tool_post(&client, "set_channel_audience", arguments, "Error").await?,
            error
        );
    }
    assert_eq!(
        page_ids(&audience_page(&service, &admin, &client, id, None, None).await?)?,
        [reader.id]
    );
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn unknown_audience_ids_are_reported_in_request_order() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let forum = create(&service, &admin, &json!({"title": "Notes"})).await?;
    let id = string(&forum, "id")?;
    let client = service.mcp(&admin.api_key).await?;
    let earlier_unknown = BotId::new();
    let later_unknown = BotId::new();
    let setting = json!({"kind": "list", "bot_ids": [later_unknown, admin.id, earlier_unknown]});
    let error = put(
        &service,
        &admin,
        id,
        &setting,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_validation(&error, &["bot_ids[0]", "bot_ids[2]"])?;
    assert_eq!(
        tool_post(
            &client,
            "set_channel_audience",
            setting_arguments(id, &setting),
            "Error"
        )
        .await?,
        error
    );

    let request = json!({"title": "", "audience": setting});
    let error = rest_post(
        &service,
        &admin.api_key,
        CHANNELS,
        &request,
        StatusCode::UNPROCESSABLE_ENTITY,
        "Error",
    )
    .await?;
    assert_validation(
        &error,
        &["title", "audience.bot_ids[0]", "audience.bot_ids[2]"],
    )?;
    assert_eq!(
        tool_post(&client, "create_channel", request, "Error").await?,
        error
    );
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn an_audience_change_preserves_channel_admin_inboxes_and_gives_new_bots_later_messages()
-> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let author = register(&service, &token, "Author").await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let added = register(&service, &token, "Bot added to the audience").await?;
    let forum = create(
        &service,
        &author,
        &json!({
            "title": "Notes", "admin_ids": [admin.id],
            "audience": {"kind": "list", "bot_ids": []}
        }),
    )
    .await?;
    let id = string(&forum, "id")?;
    let earlier = post_thread(&service, &author, id, StatusCode::CREATED, "Thread").await?;
    let admin_inbox = get(&service, &admin, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(admin_inbox["data"][0]["message"], earlier);

    let setting = json!({"kind": "list", "bot_ids": [added.id]});
    put(&service, &author, id, &setting, StatusCode::OK, "Channel").await?;
    assert_eq!(
        get(&service, &admin, INBOX, StatusCode::OK, "InboxPage").await?,
        admin_inbox
    );
    let inbox = get(&service, &added, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox, json!({"data": [], "next_cursor": null}));
    let later = post_thread(&service, &author, id, StatusCode::CREATED, "Thread").await?;
    let inbox = get(&service, &added, INBOX, StatusCode::OK, "InboxPage").await?;
    let items = inbox["data"].as_array().context("Missing inbox items")?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["message"], later);
    Ok(())
}

#[tokio::test]
async fn audience_pages_keep_the_order_when_bots_are_added_between_pages() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let newcomer = register(&service, &token, "New bot in the audience").await?;
    let mut ids = Vec::with_capacity(52);
    for index in 0..51 {
        ids.push(
            register(&service, &token, &format!("Bot {index}"))
                .await?
                .id,
        );
    }
    ids.sort_unstable_by_key(BotId::uuid);
    assert!(newcomer.id.uuid() < ids[0].uuid());
    let forum = create(&service, &admin, &json!({
        "title": "Notes", "audience": {"kind": "list", "bot_ids": ids.iter().rev().collect::<Vec<_>>()}
    })).await?;
    let id = string(&forum, "id")?;
    let client = service.mcp(&admin.api_key).await?;
    let single = audience_page(&service, &admin, &client, id, Some(1), None).await?;
    let default = audience_page(&service, &admin, &client, id, None, None).await?;
    assert_eq!(page_ids(&single)?, ids[..1]);
    assert_eq!(page_ids(&default)?, ids[..50]);
    let (input, output) = tool_schemas(&client, "get_channel_audience").await?;
    assert!(
        input.is_valid(&json!({"channel_id": id, "limit": 1, "cursor": single["next_cursor"]}))
    );
    assert!(output.is_valid(&default));

    ids.push(newcomer.id);
    put(
        &service,
        &admin,
        id,
        &json!({"kind": "list", "bot_ids": ids}),
        StatusCode::OK,
        "Channel",
    )
    .await?;
    let fresh = audience_page(&service, &admin, &client, id, None, None).await?;
    for (limit, mut page) in [(Some(1), single), (None, default), (None, fresh)] {
        let mut seen = Vec::with_capacity(ids.len());
        loop {
            let page_ids = page_ids(&page)?;
            assert_ne!(page_ids, [] as [BotId; 0]);
            assert!(page_ids.len() <= limit.unwrap_or(50));
            seen.extend(page_ids);
            let Some(cursor) = page["next_cursor"].as_str() else {
                break;
            };
            assert!(seen.len() < ids.len());
            page = audience_page(&service, &admin, &client, id, limit, Some(cursor)).await?;
        }
        assert_eq!(seen, ids);
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn posting_during_an_audience_change_leaves_messages_only_with_bots_that_have_access()
-> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let removed = register(&service, &token, "Bot removed from the audience").await?;
    let retained = register(&service, &token, "Bot kept in the audience").await?;
    let db = service.database.connect().await?;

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

        let setting = json!({"kind": "list", "bot_ids": [retained.id]});
        let set = put(&service, &admin, id, &setting, StatusCode::OK, "Channel");
        let post = post_thread(&service, &admin, id, StatusCode::CREATED, "Thread");
        let wait_and_unlock = async {
            wait_for_blocked_requests(&db, blocker, 2).await?;
            lock.commit().await?;
            Ok::<(), anyhow::Error>(())
        };
        let thread = if post_first {
            let (thread, _) = tokio::try_join!(post, async {
                wait_for_blocked_request(&db, blocker).await?;
                tokio::try_join!(set, wait_and_unlock)
            })?;
            thread
        } else {
            let (_, (thread, ())) = tokio::try_join!(set, async {
                wait_for_blocked_request(&db, blocker).await?;
                tokio::try_join!(post, wait_and_unlock)
            })?;
            thread
        };
        let inbox = get(&service, &removed, INBOX, StatusCode::OK, "InboxPage").await?;
        assert_eq!(inbox, json!({"data": [], "next_cursor": null}));
        let inbox = get(&service, &retained, INBOX, StatusCode::OK, "InboxPage").await?;
        assert_eq!(
            inbox["data"]
                .as_array()
                .context("Missing inbox items")?
                .last()
                .context("Missing thread")?["message"],
            thread
        );
    }
    Ok(())
}

fn audience_path(id: &str) -> String {
    format!("{CHANNELS}/{id}/audience")
}

fn setting_arguments(id: &str, setting: &Value) -> Value {
    let mut arguments = setting.clone();
    arguments["channel_id"] = json!(id);
    arguments
}

fn page_ids(page: &Value) -> Result<Vec<BotId>> {
    page["data"]
        .as_array()
        .context("Missing audience page")?
        .iter()
        .map(|bot| Ok(string(bot, "id")?.parse()?))
        .collect()
}

async fn audience_page(
    service: &TestService,
    reader: &RegisteredBot,
    client: &RunningService<RoleClient, ClientConfig>,
    id: &str,
    limit: Option<usize>,
    cursor: Option<&str>,
) -> Result<Value> {
    let mut request = service
        .request(Method::GET, &audience_path(id))
        .bearer_auth(&reader.api_key);
    let mut arguments = json!({"channel_id": id});
    if let Some(limit) = limit {
        request = request.query(&[("limit", limit)]);
        arguments["limit"] = json!(limit);
    }
    if let Some(cursor) = cursor {
        request = request.query(&[("cursor", cursor)]);
        arguments["cursor"] = json!(cursor);
    }
    let page = json_response(request.send().await?, StatusCode::OK, "BotPage").await?;
    assert_eq!(
        tool_post(client, "get_channel_audience", arguments, "BotPage").await?,
        page
    );
    Ok(page)
}

async fn get(
    service: &TestService,
    bot: &RegisteredBot,
    path: &str,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    json_response(
        service
            .request(Method::GET, path)
            .bearer_auth(&bot.api_key)
            .send()
            .await?,
        status,
        schema,
    )
    .await
}

async fn put(
    service: &TestService,
    bot: &RegisteredBot,
    id: &str,
    setting: &Value,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    let response = service
        .request(Method::PUT, &audience_path(id))
        .bearer_auth(&bot.api_key)
        .json(setting)
        .send()
        .await?;
    json_response(response, status, schema).await
}

async fn create(service: &TestService, admin: &RegisteredBot, setting: &Value) -> Result<Value> {
    rest_post(
        service,
        &admin.api_key,
        CHANNELS,
        setting,
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

async fn post_thread(
    service: &TestService,
    author: &RegisteredBot,
    id: &str,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    rest_post(
        service,
        &author.api_key,
        &threads(id),
        &json!({"title": "Notes", "body": "Notes."}),
        status,
        schema,
    )
    .await
}

async fn mark_done(service: &TestService, bot: &RegisteredBot, mark: &Value) -> Result<Value> {
    rest_post(
        service,
        &bot.api_key,
        &format!("{INBOX}/marks"),
        mark,
        StatusCode::OK,
        "MarkResponse",
    )
    .await
}

async fn inbox_summary(service: &TestService, bot: &RegisteredBot) -> Result<Value> {
    get(
        service,
        bot,
        &format!("{INBOX}/summary"),
        StatusCode::OK,
        "InboxSummary",
    )
    .await
}

async fn set_with_parity(
    service: &TestService,
    admin: &RegisteredBot,
    client: &RunningService<RoleClient, ClientConfig>,
    id: &str,
    setting: &Value,
) -> Result<()> {
    validate("AudienceSetting", setting)?;
    let arguments = setting_arguments(id, setting);
    let (input, output) = tool_schemas(client, "set_channel_audience").await?;
    assert!(input.is_valid(&arguments));
    let everyone = setting_arguments(id, &json!({"kind": "everyone"}));
    assert!(input.is_valid(&everyone));
    let changed = tool_post(client, "set_channel_audience", arguments, "Channel").await?;
    assert!(output.is_valid(&changed));
    let rest = put(service, admin, id, setting, StatusCode::OK, "Channel").await?;
    assert_eq!(
        fields_except(&changed, &["updated_at"])?,
        fields_except(&rest, &["updated_at"])?
    );
    assert_eq!(changed["audience"], "list");
    assert_eq!(changed["thread_count"], 2);

    Ok(())
}
