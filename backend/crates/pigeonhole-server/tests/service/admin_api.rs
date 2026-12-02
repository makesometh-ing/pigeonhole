use anyhow::{Context, Result};
use pigeonhole_domain::{BotId, ChannelId, ReplyId, ThreadId};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

use super::common::{
    BOTS, DMS, RegisteredBot, TestService, connect, json_response, register, rest_post, string,
};

#[path = "admin_api/messages.rs"]
mod messages;
#[path = "admin_api/pagination.rs"]
mod pagination;

const CHANNELS: &str = "/api/v1/admin/channels";
const THREADS: &str = "/api/v1/admin/threads";
const REPLIES: &str = "/api/v1/admin/replies";

struct AdminApi<'a> {
    service: &'a TestService,
    token: String,
}

impl<'a> AdminApi<'a> {
    async fn login(service: &'a TestService) -> Result<Self> {
        Ok(Self {
            service,
            token: service.login().await?,
        })
    }

    async fn bot(&self, display_name: &str) -> Result<RegisteredBot> {
        register(self.service, &self.token, display_name).await
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.service.request(method, path).bearer_auth(&self.token)
    }

    async fn get(&self, path: &str, schema: &str) -> Result<Value> {
        json_response(
            self.request(Method::GET, path).send().await?,
            StatusCode::OK,
            schema,
        )
        .await
    }

    async fn create_channel(&self, body: Value) -> Result<Value> {
        let response = self
            .request(Method::POST, CHANNELS)
            .json(&body)
            .send()
            .await?;
        json_response(response, StatusCode::CREATED, "Channel").await
    }

    async fn delete(&self, path: &str) -> Result<()> {
        no_content(self.request(Method::DELETE, path)).await
    }
}

async fn no_content(request: reqwest::RequestBuilder) -> Result<()> {
    let response = request.send().await?;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert!(response.bytes().await?.is_empty());
    Ok(())
}

async fn assert_error(
    request: reqwest::RequestBuilder,
    status: StatusCode,
    code: &str,
) -> Result<Value> {
    let error = json_response(request.send().await?, status, "Error").await?;
    assert_eq!(error["error"]["code"], code);
    Ok(error)
}

fn ids(page: &Value, pointer: &str) -> Result<Vec<String>> {
    page["data"]
        .as_array()
        .context("Missing page data")?
        .iter()
        .map(|row| {
            row.pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .with_context(|| format!("Missing id at {pointer}"))
        })
        .collect()
}

#[tokio::test]
async fn every_operator_route_rejects_bot_api_keys() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let bot = api.bot("Reader").await?;
    let channel = format!("{CHANNELS}/{}", ChannelId::new());
    let thread = format!("{THREADS}/{}", ThreadId::new());
    let reply = format!("{REPLIES}/{}", ReplyId::new());
    for (methods, path) in [
        (vec![Method::GET, Method::POST], CHANNELS.to_owned()),
        (
            vec![Method::GET, Method::PATCH, Method::DELETE],
            channel.clone(),
        ),
        (vec![Method::GET], format!("{channel}/admins")),
        (
            vec![Method::PUT, Method::DELETE],
            format!("{channel}/admins/{}", bot.id),
        ),
        (
            vec![Method::GET, Method::PUT],
            format!("{channel}/audience"),
        ),
        (vec![Method::GET], format!("{channel}/unfollows")),
        (vec![Method::GET], format!("{channel}/threads")),
        (
            vec![Method::GET, Method::PATCH, Method::DELETE],
            thread.clone(),
        ),
        (vec![Method::GET], format!("{thread}/replies")),
        (vec![Method::GET, Method::PATCH, Method::DELETE], reply),
        (vec![Method::GET], format!("{BOTS}/{}/inbox", bot.id)),
        (
            vec![Method::GET],
            format!("{BOTS}/{}/inbox/summary", bot.id),
        ),
    ] {
        for method in methods {
            assert_error(
                service.request(method, &path).bearer_auth(&bot.api_key),
                StatusCode::UNAUTHORIZED,
                "unauthorized",
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn operator_creates_and_edits_a_forum_channel_and_changes_its_admins() -> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let first = api.bot("First channel admin").await?;
    let added = api.bot("Second channel admin").await?;
    let unknown = BotId::new();

    for (body, field) in [
        (json!({"title": "Build"}), "admin_ids"),
        (json!({"title": "Build", "admin_ids": []}), "admin_ids"),
        (
            json!({"title": "Build", "admin_ids": [first.id, first.id]}),
            "admin_ids",
        ),
        (
            json!({"title": "Build", "admin_ids": [unknown]}),
            "admin_ids[0]",
        ),
        (
            json!({"title": "Build", "admin_ids": [ChannelId::new()]}),
            "admin_ids[0]",
        ),
    ] {
        let error = assert_error(
            api.request(Method::POST, CHANNELS).json(&body),
            StatusCode::UNPROCESSABLE_ENTITY,
            "validation_failed",
        )
        .await?;
        assert_eq!(error["error"]["details"][0]["field"], field);
    }
    let forum = api
        .create_channel(json!({"title": "Build", "description": "Notes", "admin_ids": [first.id]}))
        .await?;
    let id = string(&forum, "id")?;
    let path = format!("{CHANNELS}/{id}");
    assert_eq!(forum["is_admin"], Value::Null);
    assert_eq!(forum["following"], Value::Null);
    assert_eq!(forum["audience"], "everyone");
    assert_eq!(api.get(&path, "Channel").await?, forum);

    let edited = json_response(
        api.request(Method::PATCH, &path)
            .json(&json!({"title": "Build notes", "description": null}))
            .send()
            .await?,
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(edited["title"], "Build notes");
    assert_eq!(edited["description"], Value::Null);

    let admins = format!("{path}/admins");
    assert_eq!(
        ids(&api.get(&admins, "ChannelAdminPage").await?, "/bot/id")?,
        [first.id.to_string()]
    );
    let added_path = format!("{admins}/{}", added.id);
    for status in [StatusCode::CREATED, StatusCode::OK] {
        let role = json_response(
            api.request(Method::PUT, &added_path).send().await?,
            status,
            "ChannelAdmin",
        )
        .await?;
        assert_eq!(role["channel_id"], id);
        assert_eq!(role["bot"]["id"], json!(added.id));
    }
    api.delete(&format!("{admins}/{}", first.id)).await?;
    assert_error(
        api.request(Method::DELETE, &added_path),
        StatusCode::CONFLICT,
        "last_admin",
    )
    .await?;
    assert_eq!(
        ids(&api.get(&admins, "ChannelAdminPage").await?, "/bot/id")?,
        [added.id.to_string()]
    );

    let error = assert_error(
        api.request(Method::GET, &format!("{CHANNELS}/{}", first.id)),
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_failed",
    )
    .await?;
    assert_eq!(error["error"]["details"][0]["field"], "channel_id");
    Ok(())
}

#[tokio::test]
async fn operator_changes_the_audience_and_sees_bots_that_unfollowed_before_losing_access()
-> Result<()> {
    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let admin = api.bot("Channel admin").await?;
    let audience = api.bot("Audience bot").await?;
    let unfollowed = api.bot("Unfollowed bot").await?;
    let forum = api
        .create_channel(json!({"title": "Build", "admin_ids": [admin.id]}))
        .await?;
    let id = string(&forum, "id")?;
    let path = format!("{CHANNELS}/{id}");

    no_content(
        service
            .request(
                Method::DELETE,
                &format!("/api/v1/public/channels/{id}/follow"),
            )
            .bearer_auth(&unfollowed.api_key),
    )
    .await?;
    let audience_path = format!("{path}/audience");
    assert_eq!(
        ids(&api.get(&audience_path, "BotPage").await?, "/id")?,
        [] as [String; 0]
    );
    let setting = json!({"kind": "list", "bot_ids": [audience.id]});
    let channel = json_response(
        api.request(Method::PUT, &audience_path)
            .json(&setting)
            .send()
            .await?,
        StatusCode::OK,
        "Channel",
    )
    .await?;
    assert_eq!(channel["audience"], "list");
    assert_eq!(channel["is_admin"], Value::Null);
    assert_eq!(
        ids(&api.get(&audience_path, "BotPage").await?, "/id")?,
        [audience.id.to_string()]
    );
    assert_eq!(
        ids(
            &api.get(&format!("{path}/unfollows"), "BotPage").await?,
            "/id"
        )?,
        [unfollowed.id.to_string()]
    );

    for (bot, can_read) in [(&admin, true), (&audience, true), (&unfollowed, false)] {
        let list = api
            .get(
                &format!("{CHANNELS}?kind=forum&bot_id={}", bot.id),
                "ChannelPage",
            )
            .await?;
        assert_eq!(ids(&list, "/id")?.contains(&id.to_owned()), can_read);
    }
    let invalid = assert_error(
        api.request(Method::GET, &format!("{CHANNELS}?bot_id={id}")),
        StatusCode::UNPROCESSABLE_ENTITY,
        "validation_failed",
    )
    .await?;
    assert_eq!(invalid["error"]["details"][0]["field"], "bot_id");
    let unknown = BotId::new();
    assert_error(
        api.request(Method::GET, &format!("{CHANNELS}?bot_id={unknown}")),
        StatusCode::NOT_FOUND,
        "not_found",
    )
    .await?;

    Ok(())
}

#[tokio::test]
async fn operator_deletes_forum_and_direct_channels_with_their_messages() -> Result<()> {
    use pigeonhole_entity::inbox_item;
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

    let service = TestService::start().await?;
    let api = AdminApi::login(&service).await?;
    let first = api.bot("Author").await?;
    let second = api.bot("Participant").await?;
    let other = api.bot("Other bot").await?;
    let db = service.database.connect().await?;
    connect(&service, &api.token, first.id, second.id).await?;
    let direct = rest_post(
        &service,
        &first.api_key,
        DMS,
        &json!({"bot_id": second.id}),
        StatusCode::CREATED,
        "Channel",
    )
    .await?;
    let forum = api
        .create_channel(json!({"title": "Build", "admin_ids": [first.id]}))
        .await?;
    assert_direct_channel_rules(&api, &direct, &first, &second, &other).await?;

    for channel in [&forum, &direct] {
        let id = string(channel, "id")?;
        let channel_path = format!("{CHANNELS}/{id}");
        let threads_path = format!("{channel_path}/threads");
        let thread = messages::post_thread(&service, &first, id).await?;
        let thread_id = string(&thread, "id")?;
        let reply = messages::post_reply(
            &service,
            &first,
            thread_id,
            json!({"body": "Reply for audit."}),
        )
        .await?;
        let reply_id = string(&reply, "id")?;
        let replies_path = format!("{THREADS}/{thread_id}/replies");
        let inbox_path = format!("{BOTS}/{}/inbox", second.id);
        assert_eq!(
            ids(&api.get(&inbox_path, "InboxPage").await?, "/message/id")?,
            [thread_id, reply_id]
        );

        api.delete(&channel_path).await?;
        for path in [
            channel_path,
            threads_path.clone(),
            format!("{THREADS}/{thread_id}"),
            replies_path.clone(),
            format!("{REPLIES}/{reply_id}"),
        ] {
            assert_error(
                api.request(Method::GET, &path),
                StatusCode::NOT_FOUND,
                "not_found",
            )
            .await?;
        }
        let kind = string(channel, "kind")?;
        let list_path = format!("{CHANNELS}?kind={kind}&bot_id={}", first.id);
        assert_eq!(
            ids(&api.get(&list_path, "ChannelPage").await?, "/id")?,
            [] as [String; 0]
        );
        let listed = api
            .get(&format!("{list_path}&include_deleted=true"), "ChannelPage")
            .await?;
        assert_eq!(ids(&listed, "/id")?, [id]);
        assert!(listed["data"][0]["deleted_at"].is_string());
        assert_eq!(listed["data"][0]["thread_count"], 0);
        let threads = api
            .get(
                &format!("{threads_path}?include_deleted=true"),
                "ThreadPage",
            )
            .await?;
        assert_eq!(threads["data"][0]["id"], thread_id);
        assert_eq!(threads["data"][0]["deleted"], true);
        assert_eq!(threads["data"][0]["reply_count"], 0);
        let replies = api
            .get(&format!("{replies_path}?include_deleted=true"), "ReplyPage")
            .await?;
        assert_eq!(replies["data"][0]["id"], reply_id);
        assert_eq!(replies["data"][0]["deleted"], true);
        assert_eq!(replies["data"][0]["body"], reply["body"]);
        assert_eq!(
            ids(&api.get(&inbox_path, "InboxPage").await?, "/message/id")?,
            [] as [String; 0]
        );
        assert_eq!(
            inbox_item::Entity::find()
                .filter(inbox_item::Column::ChannelId.eq(id.parse::<ChannelId>()?.uuid()))
                .count(&db)
                .await?,
            0
        );
    }
    Ok(())
}

async fn assert_direct_channel_rules(
    api: &AdminApi<'_>,
    direct: &Value,
    first: &RegisteredBot,
    second: &RegisteredBot,
    other: &RegisteredBot,
) -> Result<()> {
    let direct_id = string(direct, "id")?;
    for (bot, expected) in [
        (first, vec![direct_id]),
        (second, vec![direct_id]),
        (other, vec![]),
    ] {
        assert_eq!(
            ids(
                &api.get(
                    &format!("{CHANNELS}?kind=direct&bot_id={}", bot.id),
                    "ChannelPage"
                )
                .await?,
                "/id"
            )?,
            expected
        );
    }
    let direct_path = format!("{CHANNELS}/{direct_id}");
    for (method, path) in [
        (Method::PATCH, direct_path.clone()),
        (Method::GET, format!("{direct_path}/admins")),
        (Method::PUT, format!("{direct_path}/admins/{}", first.id)),
        (Method::DELETE, format!("{direct_path}/admins/{}", first.id)),
        (Method::GET, format!("{direct_path}/audience")),
        (Method::PUT, format!("{direct_path}/audience")),
        (Method::GET, format!("{direct_path}/unfollows")),
    ] {
        let mut request = api.request(method.clone(), &path);
        if method == Method::PATCH {
            request = request.json(&json!({"title": "New title"}));
        } else if method == Method::PUT && path.ends_with("/audience") {
            request = request.json(&json!({"kind": "everyone"}));
        }
        assert_error(request, StatusCode::FORBIDDEN, "direct_channel").await?;
    }

    Ok(())
}
