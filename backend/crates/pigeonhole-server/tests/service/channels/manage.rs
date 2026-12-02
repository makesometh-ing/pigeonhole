//! Forum channel management through REST and MCP.

use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{channel, channel_admin, inbox_item, message};
use reqwest::{Method, StatusCode};
use rmcp::model::ClientConfig;
use rmcp::service::{RoleClient, RunningService};
use sea_orm::sea_query::{Expr, LockType};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, EntityTrait,
    QueryFilter, QuerySelect, Statement, TransactionTrait,
};
use serde_json::{Value, json};

use super::{
    CHANNELS, DMS, RegisteredBot, TestService, assert_validation, connect, register, rest_post,
    string, threads, tool_post, tool_schemas, validate,
};
use crate::common::{json_response, wait_for_blocked_request};

const THREADS: &str = "/api/v1/public/threads";
const REPLIES: &str = "/api/v1/public/replies";
const INBOX: &str = "/api/v1/public/inbox";

type McpClient = RunningService<RoleClient, ClientConfig>;

struct ChannelRequest {
    method: Method,
    path: String,
    tool: &'static str,
    arguments: Value,
    body: Option<Value>,
}

impl ChannelRequest {
    fn edit(id: &str, body: Value) -> Self {
        let mut arguments = body.clone();
        arguments["channel_id"] = json!(id);
        Self {
            method: Method::PATCH,
            path: format!("{CHANNELS}/{id}"),
            tool: "edit_channel",
            arguments,
            body: Some(body),
        }
    }

    fn delete(id: &str) -> Self {
        Self {
            method: Method::DELETE,
            path: format!("{CHANNELS}/{id}"),
            tool: "delete_channel",
            arguments: json!({"channel_id": id}),
            body: None,
        }
    }

    fn admins(id: &str) -> Self {
        Self {
            method: Method::GET,
            path: format!("{CHANNELS}/{id}/admins"),
            tool: "list_channel_admins",
            arguments: json!({"channel_id": id}),
            body: None,
        }
    }

    fn add(id: &str, bot: &str) -> Self {
        Self {
            method: Method::PUT,
            path: format!("{CHANNELS}/{id}/admins/{bot}"),
            tool: "add_channel_admin",
            arguments: json!({"channel_id": id, "bot_id": bot}),
            body: None,
        }
    }

    fn remove(id: &str, bot: &str) -> Self {
        Self {
            method: Method::DELETE,
            tool: "remove_channel_admin",
            ..Self::add(id, bot)
        }
    }

    async fn rest(
        &self,
        service: &TestService,
        caller: &RegisteredBot,
        status: StatusCode,
        schema: &str,
    ) -> Result<Value> {
        let mut request = service
            .request(self.method.clone(), &self.path)
            .bearer_auth(&caller.api_key);
        if let Some(body) = &self.body {
            request = request.json(body);
        }
        let response = request.send().await?;
        if status == StatusCode::NO_CONTENT {
            assert_eq!(response.status(), status);
            assert!(response.bytes().await?.is_empty());
            let ack = json!({"ok": true});
            validate(schema, &ack)?;
            return Ok(ack);
        }
        json_response(response, status, schema).await
    }

    async fn mcp(&self, client: &McpClient, schema: &str) -> Result<Value> {
        tool_post(client, self.tool, self.arguments.clone(), schema).await
    }

    async fn error(
        &self,
        service: &TestService,
        caller: &RegisteredBot,
        client: &McpClient,
        status: StatusCode,
        code: &str,
    ) -> Result<Value> {
        let error = self.rest(service, caller, status, "Error").await?;
        assert_eq!(error["error"]["code"], code);
        assert_eq!(self.mcp(client, "Error").await?, error);
        Ok(error)
    }
}

async fn get(
    service: &TestService,
    caller: &RegisteredBot,
    path: &str,
    status: StatusCode,
    schema: &str,
) -> Result<Value> {
    let response = service
        .request(Method::GET, path)
        .bearer_auth(&caller.api_key)
        .send()
        .await?;
    json_response(response, status, schema).await
}

async fn forum(service: &TestService, caller: &RegisteredBot, admins: &[BotId]) -> Result<Value> {
    let request = json!({"title": "Planning", "description": "Initial", "admin_ids": admins});
    validate("CreateChannelRequest", &request)?;
    rest_post(
        service,
        &caller.api_key,
        CHANNELS,
        &request,
        StatusCode::CREATED,
        "Channel",
    )
    .await
}

async fn post_thread(service: &TestService, caller: &RegisteredBot, id: &str) -> Result<Value> {
    rest_post(
        service,
        &caller.api_key,
        &threads(id),
        &json!({"title": "Schedule", "body": "Review tomorrow."}),
        StatusCode::CREATED,
        "Thread",
    )
    .await
}

fn admin_ids(page: &Value) -> Result<Vec<BotId>> {
    page["data"]
        .as_array()
        .context("Missing channel admins")?
        .iter()
        .map(|row| Ok(string(&row["bot"], "id")?.parse()?))
        .collect()
}

#[tokio::test]
async fn channel_admins_add_and_remove_roles_and_the_creating_bot_keeps_access() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let creator = register(&service, &token, "Creating bot").await?;
    let other = register(&service, &token, "Initial channel admin").await?;
    let added = register(&service, &token, "Added channel admin").await?;
    let creator_mcp = service.mcp(&creator.api_key).await?;
    let other_mcp = service.mcp(&other.api_key).await?;
    let channel = forum(&service, &creator, &[other.id]).await?;
    assert_eq!(channel["is_admin"], true);
    let id = string(&channel, "id")?;
    let path = format!("{CHANNELS}/{id}");

    let add = ChannelRequest::add(id, &added.id.to_string());
    let first = add
        .rest(&service, &creator, StatusCode::CREATED, "ChannelAdmin")
        .await?;
    assert_eq!(first["channel_id"], id);
    assert_eq!(first["bot"]["id"], json!(added.id));
    assert_eq!(add.mcp(&creator_mcp, "ChannelAdmin").await?, first);
    assert_eq!(
        add.rest(&service, &creator, StatusCode::OK, "ChannelAdmin")
            .await?,
        first
    );

    let remove = ChannelRequest::remove(id, &added.id.to_string());
    let removed = remove
        .rest(&service, &other, StatusCode::NO_CONTENT, "Ack")
        .await?;
    let readded = add.mcp(&other_mcp, "ChannelAdmin").await?;
    assert_eq!(
        add.rest(&service, &other, StatusCode::OK, "ChannelAdmin")
            .await?,
        readded
    );
    assert_eq!(remove.mcp(&other_mcp, "Ack").await?, removed);
    remove
        .error(
            &service,
            &other,
            &other_mcp,
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await?;
    ChannelRequest::add(id, &BotId::new().to_string())
        .error(
            &service,
            &other,
            &other_mcp,
            StatusCode::NOT_FOUND,
            "not_found",
        )
        .await?;

    let thread = post_thread(&service, &other, id).await?;
    let leave = ChannelRequest::remove(id, &creator.id.to_string());
    assert_eq!(leave.mcp(&creator_mcp, "Ack").await?, json!({"ok": true}));
    let reader_view = get(&service, &creator, &path, StatusCode::OK, "Channel").await?;
    assert_eq!(reader_view["is_admin"], false);
    let channels = get(&service, &creator, CHANNELS, StatusCode::OK, "ChannelPage").await?;
    assert_eq!(channels["data"], json!([reader_view]));
    let inbox = get(&service, &creator, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox["data"][0]["message"], thread);
    let list = ChannelRequest::admins(id);
    let page = list
        .rest(&service, &creator, StatusCode::OK, "ChannelAdminPage")
        .await?;
    assert_eq!(admin_ids(&page)?, [other.id]);
    assert_eq!(list.mcp(&creator_mcp, "ChannelAdminPage").await?, page);
    let admin_view = get(&service, &other, &path, StatusCode::OK, "Channel").await?;
    assert_eq!(admin_view["is_admin"], true);
    ChannelRequest::remove(id, &other.id.to_string())
        .error(
            &service,
            &other,
            &other_mcp,
            StatusCode::CONFLICT,
            "last_admin",
        )
        .await?;
    assert_eq!(list.mcp(&other_mcp, "ChannelAdminPage").await?, page);

    let edit = ChannelRequest::edit(id, json!({"title": "Release"}));
    let edited = edit.mcp(&other_mcp, "Channel").await?;
    assert_eq!(edited["title"], "Release");
    assert_eq!(
        get(&service, &other, &path, StatusCode::OK, "Channel").await?,
        edited
    );
    creator_mcp.cancel().await?;
    other_mcp.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_edits_validate_fields_and_can_clear_the_description() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let client = service.mcp(&admin.api_key).await?;
    let channel = forum(&service, &admin, &[]).await?;
    let id = string(&channel, "id")?;
    let path = format!("{CHANNELS}/{id}");
    let (input, output) = tool_schemas(&client, "edit_channel").await?;
    let mut current = channel.clone();
    for body in [
        json!({"title": "é".repeat(200)}),
        json!({"description": null}),
        json!({"description": "é".repeat(4000)}),
        json!({"description": ""}),
    ] {
        validate("UpdateChannelRequest", &body)?;
        let edit = ChannelRequest::edit(id, body.clone());
        assert!(input.is_valid(&edit.arguments));
        let rest = edit
            .rest(&service, &admin, StatusCode::OK, "Channel")
            .await?;
        let mcp = edit.mcp(&client, "Channel").await?;
        assert!(output.is_valid(&mcp));
        for field in ["title", "description"] {
            let expected = body.get(field).unwrap_or(&current[field]);
            assert_eq!(&rest[field], expected);
            assert_eq!(&mcp[field], expected);
        }
        assert_eq!(
            super::fields_except(&rest, &["updated_at"])?,
            super::fields_except(&mcp, &["updated_at"])?
        );
        assert_eq!(mcp["created_at"], channel["created_at"]);
        assert_eq!(mcp["is_admin"], true);
        assert_eq!(
            get(&service, &admin, &path, StatusCode::OK, "Channel").await?,
            mcp
        );
        current = mcp;
    }
    for (body, fields) in [
        (json!({}), vec!["body"]),
        (json!({"title": null}), vec!["title"]),
        (
            json!({"title": "", "description": "\0"}),
            vec!["title", "description"],
        ),
        (
            json!({"title": "é".repeat(201), "description": "é".repeat(4001)}),
            vec!["title", "description"],
        ),
    ] {
        let edit = ChannelRequest::edit(id, body);
        assert!(!input.is_valid(&edit.arguments));
        let error = edit
            .error(
                &service,
                &admin,
                &client,
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
            )
            .await?;
        assert_validation(&error, &fields)?;
    }
    assert_eq!(
        get(&service, &admin, &path, StatusCode::OK, "Channel").await?,
        current
    );
    let error = ChannelRequest::edit(&ChannelId::new().to_string(), json!({}))
        .error(
            &service,
            &admin,
            &client,
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        )
        .await?;
    assert_validation(&error, &["body"])?;
    assert_eq!(
        error["error"]["details"][0]["problem"],
        "At least one of title and description is required."
    );
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_management_checks_access_before_forum_kind_and_role() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let participant = register(&service, &token, "Other participant").await?;
    let client = service.mcp(&reader.api_key).await?;
    let forum = forum(&service, &admin, &[]).await?;
    let forum_id = string(&forum, "id")?;
    connect(&service, &token, reader.id, participant.id).await?;
    let direct = rest_post(
        &service,
        &reader.api_key,
        DMS,
        &json!({"bot_id": participant.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    assert_eq!(direct["is_admin"], false);
    let direct_id = string(&direct, "id")?;
    let target = admin.id.to_string();
    let db = service.database.connect().await?;
    let admin_client = service.mcp(&admin.api_key).await?;
    for (id, caller, mcp, code, status) in [
        (
            forum_id,
            &reader,
            &client,
            "forbidden",
            StatusCode::FORBIDDEN,
        ),
        (
            direct_id,
            &reader,
            &client,
            "direct_channel",
            StatusCode::FORBIDDEN,
        ),
        (
            direct_id,
            &admin,
            &admin_client,
            "not_found",
            StatusCode::NOT_FOUND,
        ),
    ] {
        for request in management_requests(id, &target) {
            if code == "forbidden" && request.method == Method::GET {
                continue;
            }
            request.error(&service, caller, mcp, status, code).await?;
        }
    }
    set_empty_audience_list(&db, forum_id.parse()?).await?;
    for request in management_requests(forum_id, &target) {
        request
            .error(
                &service,
                &reader,
                &client,
                StatusCode::NOT_FOUND,
                "not_found",
            )
            .await?;
    }
    client.cancel().await?;
    admin_client.cancel().await?;
    Ok(())
}

fn management_requests(id: &str, bot: &str) -> [ChannelRequest; 5] {
    [
        ChannelRequest::edit(id, json!({"title": "Release"})),
        ChannelRequest::delete(id),
        ChannelRequest::add(id, bot),
        ChannelRequest::remove(id, bot),
        ChannelRequest::admins(id),
    ]
}

async fn set_empty_audience_list(db: &DatabaseConnection, id: ChannelId) -> Result<()> {
    channel::Entity::update_many()
        .col_expr(channel::Column::Audience, Expr::val("list"))
        .filter(channel::Column::Id.eq(id.uuid()))
        .exec(db)
        .await?;
    Ok(())
}

#[tokio::test]
async fn removing_a_channel_admin_clears_inbox_messages_when_access_ends() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First channel admin").await?;
    let second = register(&service, &token, "Second channel admin").await?;
    let channel = forum(&service, &first, &[second.id]).await?;
    let id = string(&channel, "id")?;
    let channel_id: ChannelId = id.parse()?;
    let path = format!("{CHANNELS}/{id}");
    let thread = post_thread(&service, &first, id).await?;
    let inbox = get(&service, &second, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox["data"][0]["message"], thread);

    let db = service.database.connect().await?;
    set_empty_audience_list(&db, channel_id).await?;
    let before = get(&service, &second, &path, StatusCode::OK, "Channel").await?;
    assert_eq!(before["is_admin"], true);
    ChannelRequest::remove(id, &second.id.to_string())
        .rest(&service, &first, StatusCode::NO_CONTENT, "Ack")
        .await?;

    let hidden = get(&service, &second, &path, StatusCode::NOT_FOUND, "Error").await?;
    assert_eq!(hidden["error"]["code"], "not_found");
    let inbox = get(&service, &second, INBOX, StatusCode::OK, "InboxPage").await?;
    assert_eq!(inbox, json!({"data": [], "next_cursor": null}));
    assert_eq!(
        inbox_item::Entity::find()
            .filter(inbox_item::Column::ChannelId.eq(channel_id.uuid()))
            .filter(inbox_item::Column::BotId.eq(second.id.uuid()))
            .all(&db)
            .await?,
        [] as [inbox_item::Model; 0]
    );
    let mark = rest_post(
        &service,
        &second.api_key,
        &format!("{INBOX}/marks"),
        &json!({"messages": [{"message_id": thread["id"], "revision": thread["revision"]}]}),
        StatusCode::OK,
        "MarkResponse",
    )
    .await?;
    assert_eq!(
        mark,
        json!({"results": [{"message_id": thread["id"], "outcome": "not_found", "state": null}]})
    );
    let summary = get(
        &service,
        &second,
        &format!("{INBOX}/summary"),
        StatusCode::OK,
        "InboxSummary",
    )
    .await?;
    assert_eq!(summary, json!({"new": 0, "by_channel": []}));
    Ok(())
}

#[tokio::test]
async fn channel_management_validates_path_ids_over_rest_and_mcp() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let client = service.mcp(&admin.api_key).await?;
    let channel = forum(&service, &admin, &[]).await?;
    let id = string(&channel, "id")?;
    let wrong_channel = admin.id.to_string();
    let wrong_bot = id;
    for (request, field) in management_requests(&wrong_channel, &wrong_channel)
        .into_iter()
        .map(|request| (request, "channel_id"))
        .chain([
            (ChannelRequest::add(id, wrong_bot), "bot_id"),
            (ChannelRequest::remove(id, wrong_bot), "bot_id"),
            (ChannelRequest::add("%FF", &wrong_channel), "channel_id"),
            (ChannelRequest::remove(id, "%FF"), "bot_id"),
        ])
    {
        let error = request
            .error(
                &service,
                &admin,
                &client,
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
            )
            .await?;
        assert_validation(&error, &[field])?;
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_delete_keeps_rows_and_removes_messages_from_inboxes() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let other = register(&service, &token, "Other reader").await?;
    let admin_mcp = service.mcp(&admin.api_key).await?;
    let reader_mcp = service.mcp(&reader.api_key).await?;
    let db = service.database.connect().await?;
    let kept = forum(&service, &admin, &[]).await?;
    let kept_id = string(&kept, "id")?;
    let kept_thread = post_thread(&service, &admin, kept_id).await?;
    for via_mcp in [false, true] {
        let removed = forum(&service, &admin, &[]).await?;
        let id = string(&removed, "id")?;
        let channel_id: ChannelId = id.parse()?;
        let thread = post_thread(&service, &admin, id).await?;
        let thread_id = string(&thread, "id")?;
        let reply = rest_post(
            &service,
            &admin.api_key,
            &format!("{THREADS}/{thread_id}/replies"),
            &json!({"body": "Confirmed."}),
            StatusCode::CREATED,
            "Reply",
        )
        .await?;
        let marked = rest_post(
            &service,
            &reader.api_key,
            &format!("{INBOX}/marks"),
            &json!({"messages": [{"message_id": reply["id"], "revision": reply["revision"]}]}),
            StatusCode::OK,
            "MarkResponse",
        )
        .await?;
        assert_eq!(marked["results"][0]["outcome"], "updated");
        let count = inbox_item::Entity::find()
            .filter(inbox_item::Column::ChannelId.eq(channel_id.uuid()))
            .all(&db)
            .await?;
        assert_eq!(count.len(), 4);

        let delete = ChannelRequest::delete(id);
        let ack = if via_mcp {
            delete.mcp(&admin_mcp, "Ack").await?
        } else {
            delete
                .rest(&service, &admin, StatusCode::NO_CONTENT, "Ack")
                .await?
        };
        assert_eq!(ack, json!({"ok": true}));
        assert_deleted(&service, &reader, id, &thread, &reply).await?;
        assert_inbox_after_delete(&service, &reader, &reader_mcp, kept_id, &kept_thread).await?;

        let row = channel::Entity::find_by_id(channel_id.uuid())
            .one(&db)
            .await?
            .context("Missing deleted channel")?;
        assert!(row.deleted_at.is_some());
        let messages = message::Entity::find()
            .filter(message::Column::ChannelId.eq(channel_id.uuid()))
            .all(&db)
            .await?;
        assert_eq!(messages.len(), 2);
        assert!(
            messages
                .iter()
                .all(|message| message.deleted_at == row.deleted_at)
        );
        assert_eq!(
            inbox_item::Entity::find()
                .filter(inbox_item::Column::ChannelId.eq(channel_id.uuid()))
                .all(&db)
                .await?,
            [] as [inbox_item::Model; 0]
        );
    }
    assert_eq!(
        get(&service, &other, INBOX, StatusCode::OK, "InboxPage").await?["data"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    admin_mcp.cancel().await?;
    reader_mcp.cancel().await?;
    Ok(())
}

async fn assert_deleted(
    service: &TestService,
    reader: &RegisteredBot,
    id: &str,
    thread: &Value,
    reply: &Value,
) -> Result<()> {
    let thread_id = string(thread, "id")?;
    let reply_id = string(reply, "id")?;
    for path in [
        format!("{CHANNELS}/{id}"),
        format!("{CHANNELS}/{id}/admins"),
        threads(id),
        format!("{THREADS}/{thread_id}"),
        format!("{THREADS}/{thread_id}/replies"),
        format!("{REPLIES}/{reply_id}"),
    ] {
        let error = get(service, reader, &path, StatusCode::NOT_FOUND, "Error").await?;
        assert_eq!(error["error"]["code"], "not_found");
    }
    Ok(())
}

async fn assert_inbox_after_delete(
    service: &TestService,
    reader: &RegisteredBot,
    client: &McpClient,
    kept_id: &str,
    kept: &Value,
) -> Result<()> {
    let list = get(service, reader, INBOX, StatusCode::OK, "InboxPage").await?;
    let data = list["data"].as_array().context("Missing inbox data")?;
    assert_eq!(data.len(), 1);
    assert_eq!(data[0]["message"], *kept);
    assert_eq!(
        tool_post(client, "list_inbox", json!({}), "InboxPage").await?,
        list
    );
    let done = get(
        service,
        reader,
        &format!("{INBOX}?state=done"),
        StatusCode::OK,
        "InboxPage",
    )
    .await?;
    assert_eq!(done, json!({"data": [], "next_cursor": null}));
    assert_eq!(
        tool_post(client, "list_inbox", json!({"state": "done"}), "InboxPage").await?,
        done
    );
    let summary = get(
        service,
        reader,
        &format!("{INBOX}/summary"),
        StatusCode::OK,
        "InboxSummary",
    )
    .await?;
    assert_eq!(
        summary,
        json!({"new": 1, "by_channel": [{"channel_id": kept_id, "new": 1}]})
    );
    assert_eq!(
        tool_post(client, "inbox_summary", json!({}), "InboxSummary").await?,
        summary
    );
    Ok(())
}

#[tokio::test]
async fn concurrent_removals_leave_one_channel_admin() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First channel admin").await?;
    let second = register(&service, &token, "Second channel admin").await?;
    let channel = forum(&service, &first, &[second.id]).await?;
    let id = string(&channel, "id")?;
    let db = service.database.connect().await?;

    let remove_first = ChannelRequest::remove(id, &first.id.to_string());
    let remove_second = ChannelRequest::remove(id, &second.id.to_string());
    let (ack, error) = run_concurrent_admin_requests(
        &db,
        id.parse()?,
        remove_first.rest(&service, &first, StatusCode::NO_CONTENT, "Ack"),
        remove_second.rest(&service, &second, StatusCode::CONFLICT, "Error"),
    )
    .await?;
    assert_eq!(ack, json!({"ok": true}));
    assert_eq!(error["error"]["code"], "last_admin");
    let client = service.mcp(&second.api_key).await?;
    assert_eq!(remove_second.mcp(&client, "Error").await?, error);
    let admins = ChannelRequest::admins(id);
    let page = admins
        .rest(&service, &second, StatusCode::OK, "ChannelAdminPage")
        .await?;
    assert_eq!(admin_ids(&page)?, [second.id]);
    assert_eq!(admins.mcp(&client, "ChannelAdminPage").await?, page);
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn concurrent_adds_return_one_new_and_one_existing_channel_admin() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let first = register(&service, &token, "First channel admin").await?;
    let second = register(&service, &token, "Second channel admin").await?;
    let added = register(&service, &token, "Added channel admin").await?;
    let channel = forum(&service, &first, &[second.id]).await?;
    let id = string(&channel, "id")?;
    let db = service.database.connect().await?;
    let add = ChannelRequest::add(id, &added.id.to_string());
    let (created, existing) = run_concurrent_admin_requests(
        &db,
        id.parse()?,
        add.rest(&service, &first, StatusCode::CREATED, "ChannelAdmin"),
        add.rest(&service, &second, StatusCode::OK, "ChannelAdmin"),
    )
    .await?;
    assert_eq!(created["channel_id"], id);
    assert_eq!(created["bot"]["id"], json!(added.id));
    assert_eq!(existing, created);
    Ok(())
}

async fn run_concurrent_admin_requests(
    db: &DatabaseConnection,
    id: ChannelId,
    first: impl Future<Output = Result<Value>>,
    second: impl Future<Output = Result<Value>>,
) -> Result<(Value, Value)> {
    let lock = db.begin().await?;
    channel::Entity::find_by_id(id.uuid())
        .lock(LockType::KeyShare)
        .one(&lock)
        .await?
        .context("Missing channel")?;
    let blocker = backend_pid(&lock).await?;
    tokio::try_join!(first, async {
        let waiter = blocked_pid(db, blocker).await?;
        let (result, ()) = tokio::try_join!(second, async {
            wait_for_blocked_request(db, waiter).await?;
            lock.commit().await?;
            Ok(())
        })?;
        Ok(result)
    })
}

#[tokio::test]
async fn channel_admin_pages_use_added_at_then_bot_id_with_an_insert_between_pages() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let incoming = register(&service, &token, "Incoming channel admin").await?;
    let creator = register(&service, &token, "Channel admin").await?;
    let mut expected = Vec::with_capacity(53);
    for index in 0..51 {
        expected.push(
            register(&service, &token, &format!("Channel admin {index}"))
                .await?
                .id,
        );
    }
    let channel = forum(&service, &creator, &expected).await?;
    let id = string(&channel, "id")?;
    let db = service.database.connect().await?;
    let added_at = "2026-01-01T00:00:00.123456Z".parse::<chrono::DateTime<chrono::Utc>>()?;
    channel_admin::Entity::update_many()
        .col_expr(channel_admin::Column::AddedAt, Expr::val(added_at))
        .filter(channel_admin::Column::ChannelId.eq(id.parse::<ChannelId>()?.uuid()))
        .exec(&db)
        .await?;
    expected.push(creator.id);
    expected.sort_unstable_by_key(BotId::uuid);
    assert!(incoming.id.uuid() < expected[0].uuid());
    let client = service.mcp(&reader.api_key).await?;
    let listing = ChannelRequest::admins(id);
    let single = admin_page(&service, &reader, &client, &listing, Some(1), None).await?;
    let default = admin_page(&service, &reader, &client, &listing, None, None).await?;
    assert_eq!(admin_ids(&single)?.len(), 1);
    assert_eq!(admin_ids(&default)?.len(), 50);
    let (input, output) = tool_schemas(&client, "list_channel_admins").await?;
    assert!(
        input.is_valid(&json!({"channel_id": id, "limit": 1, "cursor": single["next_cursor"]}))
    );
    assert!(output.is_valid(&default));
    assert!(single["next_cursor"].is_string());
    assert!(default["next_cursor"].is_string());

    ChannelRequest::add(id, &incoming.id.to_string())
        .rest(&service, &creator, StatusCode::CREATED, "ChannelAdmin")
        .await?;
    expected.push(incoming.id);
    let fresh = admin_page(&service, &reader, &client, &listing, None, None).await?;
    for (limit, mut page) in [(Some(1), single), (None, default), (None, fresh)] {
        let mut seen = Vec::with_capacity(expected.len());
        loop {
            let ids = admin_ids(&page)?;
            assert_ne!(ids, [] as [BotId; 0]);
            assert!(ids.len() <= limit.unwrap_or(50));
            seen.extend(ids);
            let Some(cursor) = page["next_cursor"].as_str() else {
                break;
            };
            assert!(seen.len() < expected.len());
            page = admin_page(&service, &reader, &client, &listing, limit, Some(cursor)).await?;
        }
        assert_eq!(seen, expected);
    }
    client.cancel().await?;
    Ok(())
}

async fn admin_page(
    service: &TestService,
    reader: &RegisteredBot,
    client: &McpClient,
    listing: &ChannelRequest,
    limit: Option<usize>,
    cursor: Option<&str>,
) -> Result<Value> {
    let mut request = service
        .request(Method::GET, &listing.path)
        .bearer_auth(&reader.api_key);
    let mut arguments = listing.arguments.clone();
    if let Some(limit) = limit {
        request = request.query(&[("limit", limit)]);
        arguments["limit"] = json!(limit);
    }
    if let Some(cursor) = cursor {
        request = request.query(&[("cursor", cursor)]);
        arguments["cursor"] = json!(cursor);
    }
    let page = json_response(request.send().await?, StatusCode::OK, "ChannelAdminPage").await?;
    assert_eq!(
        tool_post(client, listing.tool, arguments, "ChannelAdminPage").await?,
        page
    );
    Ok(page)
}

#[tokio::test]
async fn channel_admin_page_validates_query_before_access() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let reader = register(&service, &token, "Reader").await?;
    let client = service.mcp(&reader.api_key).await?;
    let id = ChannelId::new().to_string();
    let list = ChannelRequest::admins(&id);
    for (field, value, argument) in [
        ("limit", "201", json!(201)),
        ("cursor", "invalid", json!("invalid")),
        (
            "cursor",
            "AAAAAAAAAAAAAAAAAAAAAA",
            json!("AAAAAAAAAAAAAAAAAAAAAA"),
        ),
    ] {
        let response = service
            .request(Method::GET, &list.path)
            .query(&[(field, value)])
            .bearer_auth(&reader.api_key)
            .send()
            .await?;
        let error = json_response(response, StatusCode::UNPROCESSABLE_ENTITY, "Error").await?;
        assert_validation(&error, &[field])?;
        let mut arguments = list.arguments.clone();
        arguments[field] = argument;
        assert_eq!(
            tool_post(&client, list.tool, arguments, "Error").await?,
            error
        );
    }
    client.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn channel_delete_locks_the_channel_before_posts_and_marks() -> Result<()> {
    let service = TestService::start().await?;
    let token = service.login().await?;
    let admin = register(&service, &token, "Channel admin").await?;
    let reader = register(&service, &token, "Reader").await?;
    let db = service.database.connect().await?;
    for mark in [false, true] {
        let channel = forum(&service, &admin, &[]).await?;
        let id = string(&channel, "id")?;
        let thread = post_thread(&service, &admin, id).await?;
        let thread_id = string(&thread, "id")?.parse::<ThreadId>()?;
        let lock = db.begin().await?;
        message::Entity::find_by_id(thread_id.uuid())
            .lock(LockType::Share)
            .one(&lock)
            .await?
            .context("Missing thread")?;
        let blocker = backend_pid(&lock).await?;
        let delete = ChannelRequest::delete(id);
        tokio::try_join!(
            delete.rest(&service, &admin, StatusCode::NO_CONTENT, "Ack"),
            async {
                let waiter = blocked_pid(&db, blocker).await?;
                tokio::try_join!(
                    async {
                        if mark {
                            let result = rest_post(
                                &service,
                                &reader.api_key,
                                &format!("{INBOX}/marks"),
                                &json!({"messages": [{"message_id": thread_id, "revision": 1}]}),
                                StatusCode::OK,
                                "MarkResponse",
                            )
                            .await?;
                            assert_eq!(result["results"][0]["outcome"], "not_found");
                        } else {
                            let error = rest_post(
                                &service,
                                &reader.api_key,
                                &threads(id),
                                &json!({"title": "Schedule", "body": "Review tomorrow."}),
                                StatusCode::NOT_FOUND,
                                "Error",
                            )
                            .await?;
                            assert_eq!(error["error"]["code"], "not_found");
                        }
                        Ok::<(), anyhow::Error>(())
                    },
                    async {
                        wait_for_blocked_request(&db, waiter).await?;
                        lock.commit().await?;
                        Ok(())
                    }
                )?;
                Ok(())
            }
        )?;
    }
    Ok(())
}

async fn backend_pid(transaction: &DatabaseTransaction) -> Result<i32> {
    Ok(transaction
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await?
        .context("Missing Postgres backend pid")?
        .try_get("", "pid")?)
}

async fn blocked_pid(db: &DatabaseConnection, blocker: i32) -> Result<i32> {
    wait_for_blocked_request(db, blocker).await?;
    Ok(db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pid FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid))",
            [blocker.into()],
        ))
        .await?
        .context("Missing blocked request")?
        .try_get("", "pid")?)
}
