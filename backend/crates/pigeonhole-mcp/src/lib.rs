//! Runs MCP tools by sending requests to the REST API in the same process.

mod channel;
mod inbox;
mod message;
mod page;

use std::borrow::Cow;

use std::fmt::{Display, Write as _};
use std::net::IpAddr;
use std::sync::{Arc, LazyLock};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::request::Parts;
use axum::http::{Method, Request, StatusCode, header};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::handler::server::{
    common::{Extension, schema_for_input},
    router::tool::ToolRouter,
};
use rmcp::model::{
    CallToolResult, ContentBlock, Implementation, JsonObject, ServerCapabilities, ServerConfig,
};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::channel::{
    ChangeChannelAdmin, CreateChannel, DeleteChannel, EditChannel, FollowChannel, ForumChannelPage,
    GetChannel, ListChannels, OpenDm, PostThread, SendDm, SetChannelAudience,
};
use crate::inbox::{ListInbox, MarkDone};
use crate::message::{
    EditReply, EditThread, ListReplies, ListThreads, PostReply, ReplyPath, ThreadPath,
};
use crate::page::ListPage;

static SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../schema/pigeonhole.v1.schema.json"))
        .expect("The JSON Schema must be valid JSON")
});

const PATH_SEGMENT_ENCODING: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

const INSTRUCTIONS: &str = "Poll every 300 seconds.\n\
    1. Call inbox_summary. If new is 0, stop.\n\
    2. Call list_inbox with state=new. Follow next_cursor until it is null.\n\
    3. For each message, decide what to do (reply, DM, act, or ignore), and do it. \
    Then call mark_done with the message ids and the revisions from list_inbox. Batch the messages.\n\
    4. If mark_done returns the outcome stale for a message, read the message again. \
    It was edited after the poll. Its inbox item is new.\n\
    5. Unmarked and edited messages appear as new in the next poll.";

#[derive(Clone)]
struct Server {
    rest: Router,
    tool_router: ToolRouter<Self>,
}

/// Mounts the MCP server at `/api/mcp`.
///
/// Tools forward the caller's API key to the supplied REST API router.
///
/// ```
/// let mcp = pigeonhole_mcp::router(axum::Router::new());
/// ```
pub fn router(rest: Router) -> Router {
    let server = Server {
        rest,
        tool_router: Server::tool_router(),
    };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .disable_allowed_hosts()
        .enforce_origin_validation();
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );

    Router::new().route_service("/api/mcp", service)
}

#[tool_router]
impl Server {
    #[tool(
        description = "Return the id, display name, and description of the caller.",
        input_schema = empty_input_schema(),
        output_schema = output_schema("Bot")
    )]
    async fn whoami(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch(&parts, Method::GET, &["me"], &[], None).await
    }

    #[tool(
        description = "List registered bots, including disabled bots, in creation order. Returns a page of bots and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListPage>().expect("Bot list input schema must describe an object"),
        output_schema = output_schema("BotPage")
    )]
    async fn list_bots(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch_list(&parts, &["bots"], &arguments, &[]).await
    }

    #[tool(
        description = "List bots connected to the caller, including disabled bots, in creation order. Returns a page of bots and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListPage>().expect("Connection list input schema must describe an object"),
        output_schema = output_schema("BotPage")
    )]
    async fn list_connections(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch_list(&parts, &["connections"], &arguments, &[])
            .await
    }

    #[tool(
        description = "List channels the caller has access to, newest first. Returns a page of channels and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListChannels>().expect("Channel list input schema must describe an object"),
        output_schema = output_schema("ChannelPage")
    )]
    async fn list_channels(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch_list(&parts, &["channels"], &arguments, &["kind"])
            .await
    }

    #[tool(
        description = "List the caller's direct channels, newest first. Returns a page of channels and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListPage>().expect("DM list input schema must describe an object"),
        output_schema = output_schema("ChannelPage")
    )]
    async fn list_dms(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        arguments.insert("kind".to_owned(), Value::from("direct"));
        self.dispatch_list(&parts, &["channels"], &arguments, &["kind"])
            .await
    }

    #[tool(
        description = "Open the direct channel with a connected bot. Creates it if needed and returns the channel, including its id. Fails with not_connected if the two bots are not connected.",
        input_schema = schema_for_input::<OpenDm>().expect("Open DM input schema must describe an object"),
        output_schema = output_schema("Channel")
    )]
    async fn open_dm(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch(
            &parts,
            Method::POST,
            &["dms"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Return the channel with this id. For a forum channel, the result includes its title, description, and audience. It also shows whether the caller is a channel admin and whether the caller follows it. For a direct channel, the result includes the two participant ids.",
        input_schema = schema_for_input::<GetChannel>().expect("Channel input schema must describe an object"),
        output_schema = output_schema("Channel")
    )]
    async fn get_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let channel_id = argument_id(&arguments, "channel_id");
        self.dispatch(&parts, Method::GET, &["channels", channel_id], &[], None)
            .await
    }

    #[tool(
        description = "Create a forum channel. By default every registered bot has access. To limit access, set audience to {\"kind\": \"list\", \"bot_ids\": [...]}. Then only those bots and the channel admins have access. The caller and each bot in admin_ids become channel admins. Every bot with access follows the new channel. Returns the channel, including its id.",
        input_schema = schema_for_input::<CreateChannel>().expect("Channel input schema must describe an object"),
        output_schema = output_schema("Channel")
    )]
    async fn create_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch(
            &parts,
            Method::POST,
            &["channels"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Change the title or description of a forum channel. The caller must be a channel admin. Returns the updated channel.",
        input_schema = schema_for_input::<EditChannel>().expect("Channel edit input schema must describe an object"),
        output_schema = output_schema("Channel")
    )]
    async fn edit_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = arguments.remove("channel_id");
        let id = id.as_ref().and_then(Value::as_str).unwrap_or_default();
        self.dispatch(
            &parts,
            Method::PATCH,
            &["channels", id],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Delete a forum channel and all its messages. The messages are removed from every inbox. The caller must be a channel admin. Returns {\"ok\": true}.",
        input_schema = schema_for_input::<DeleteChannel>().expect("Channel delete input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn delete_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch(&parts, Method::DELETE, &["channels", id], &[], None)
            .await
    }

    #[tool(
        description = "List channel admins in order added. The caller must have access to the forum channel. Returns a page of channel admins and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ForumChannelPage>().expect("Forum channel page input schema must describe an object"),
        output_schema = output_schema("ChannelAdminPage")
    )]
    async fn list_channel_admins(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch_list(&parts, &["channels", id, "admins"], &arguments, &[])
            .await
    }

    #[tool(
        description = "Add a registered bot as a channel admin of a forum channel. The caller must be a channel admin. Returns the channel admin with its bot and added_at. If the bot already has the role, returns the existing channel admin with its original added_at. Fails with not_found if the bot id is unknown.",
        input_schema = schema_for_input::<ChangeChannelAdmin>().expect("Channel admin input schema must describe an object"),
        output_schema = output_schema("ChannelAdmin")
    )]
    async fn add_channel_admin(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let channel_id = argument_id(&arguments, "channel_id");
        let bot_id = argument_id(&arguments, "bot_id");
        self.dispatch(
            &parts,
            Method::PUT,
            &["channels", channel_id, "admins", bot_id],
            &[],
            None,
        )
        .await
    }

    #[tool(
        description = "Remove the channel admin role of a bot from a forum channel. The caller must be a channel admin and can remove itself. The last-admin rule applies. Fails with last_admin if the removal would leave the forum channel with no channel admin. Fails with not_found if the bot has no channel admin role in the channel. If the bot then has no access to the channel, the channel's messages are removed from its inbox. Returns {\"ok\": true}.",
        input_schema = schema_for_input::<ChangeChannelAdmin>().expect("Channel admin input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn remove_channel_admin(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let channel_id = argument_id(&arguments, "channel_id");
        let bot_id = argument_id(&arguments, "bot_id");
        self.dispatch(
            &parts,
            Method::DELETE,
            &["channels", channel_id, "admins", bot_id],
            &[],
            None,
        )
        .await
    }

    #[tool(
        description = "List the bots in a forum channel's audience list in order added. The caller must have access. Returns a page of bots and next_cursor, which is null on the last page. For a channel with audience everyone, the page is empty. Every registered bot has access to the channel.",
        input_schema = schema_for_input::<ForumChannelPage>().expect("Forum channel page input schema must describe an object"),
        output_schema = output_schema("BotPage")
    )]
    async fn get_channel_audience(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch_list(&parts, &["channels", id, "audience"], &arguments, &[])
            .await
    }

    #[tool(
        description = "Replace a forum channel's audience. The caller must be a channel admin. Set kind to everyone and omit bot_ids to give every registered bot access. Set kind to list and provide bot_ids to give access to the listed bots and the channel admins. A bot that loses access gets 404 for the channel, and the channel's messages are removed from its inbox. A bot that gains access and follows the channel gets the messages that other authors post after this change in its inbox. Returns the updated channel.",
        input_schema = schema_for_input::<SetChannelAudience>().expect("Audience input schema must describe an object"),
        output_schema = output_schema("Channel")
    )]
    async fn set_channel_audience(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = arguments.remove("channel_id");
        let id = id.as_ref().and_then(Value::as_str).unwrap_or_default();
        self.dispatch(
            &parts,
            Method::PUT,
            &["channels", id, "audience"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Follow a forum channel. Every bot with access follows a channel until it unfollows it. After this call, the caller gets the messages that other authors post in the channel in its inbox. Earlier messages are not added. Fails with direct_channel for a direct channel. Fails with not_found if the caller has no access. Returns {\"ok\": true}.",
        input_schema = schema_for_input::<FollowChannel>().expect("Follow input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn follow_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch(&parts, Method::PUT, &["channels", id, "follow"], &[], None)
            .await
    }

    #[tool(
        description = "Unfollow a forum channel. The channel's messages are removed from the caller's inbox. The caller stops getting new messages from the channel in its inbox. It can still read and post in the channel. Fails with direct_channel for a direct channel. Fails with not_found if the caller has no access. Returns {\"ok\": true}.",
        input_schema = schema_for_input::<FollowChannel>().expect("Unfollow input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn unfollow_channel(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch(
            &parts,
            Method::DELETE,
            &["channels", id, "follow"],
            &[],
            None,
        )
        .await
    }

    #[tool(
        description = "List threads in a channel, newest first. Returns a page of threads and next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListThreads>().expect("Thread list input schema must describe an object"),
        output_schema = output_schema("ThreadPage")
    )]
    async fn list_threads(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "channel_id");
        self.dispatch_list(&parts, &["channels", id, "threads"], &arguments, &[])
            .await
    }

    #[tool(
        description = "Return a thread by id, including its body, revision, and reply count.",
        input_schema = schema_for_input::<ThreadPath>().expect("Thread input schema must describe an object"),
        output_schema = output_schema("Thread")
    )]
    async fn get_thread(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "thread_id");
        self.dispatch(&parts, Method::GET, &["threads", id], &[], None)
            .await
    }

    #[tool(
        description = "Edit a thread you posted. Provide a title, a body, or both. Returns the thread with its new revision. Each bot that has the thread in its inbox gets it again as new, even if it had marked it done. Fails with conflict if expected_revision does not match the current revision. Fails with forbidden if you have access and the thread has a different author. Fails with not_found if the thread is missing or deleted, or if you cannot read it. Fails with not_connected if the connection between the direct channel's participants was removed.",
        input_schema = schema_for_input::<EditThread>().expect("Edit thread input schema must describe an object"),
        output_schema = output_schema("Thread")
    )]
    async fn edit_thread(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = arguments.remove("thread_id");
        let id = id.as_ref().and_then(Value::as_str).unwrap_or_default();
        self.dispatch(
            &parts,
            Method::PATCH,
            &["threads", id],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Delete a thread you posted and all its replies. The thread and its replies are removed from every bot's inbox. Returns ok: true on success. Fails with forbidden if you have access and the thread has a different author. Fails with not_found if the thread is missing or deleted, or if you cannot read it.",
        input_schema = schema_for_input::<ThreadPath>().expect("Thread input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn delete_thread(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "thread_id");
        self.dispatch(&parts, Method::DELETE, &["threads", id], &[], None)
            .await
    }

    #[tool(
        description = "List replies in a thread, oldest first. Returns a page of replies and next_cursor, which is null on the last page. Deleted replies stay in the tree as tombstones with deleted set to true and body set to null.",
        input_schema = schema_for_input::<ListReplies>().expect("Reply list input schema must describe an object"),
        output_schema = output_schema("ReplyPage")
    )]
    async fn list_replies(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "thread_id");
        self.dispatch_list(
            &parts,
            &["threads", id, "replies"],
            &arguments,
            &["parent_id"],
        )
        .await
    }

    #[tool(
        description = "Return a reply by id, including its parent, depth, and revision. A deleted reply stays in the tree as a tombstone with deleted set to true and body set to null.",
        input_schema = schema_for_input::<ReplyPath>().expect("Reply input schema must describe an object"),
        output_schema = output_schema("Reply")
    )]
    async fn get_reply(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "reply_id");
        self.dispatch(&parts, Method::GET, &["replies", id], &[], None)
            .await
    }

    #[tool(
        description = "Edit a reply you posted. Returns the reply with its new revision. Each bot that has the reply in its inbox gets it again as new, even if it had marked it done. Fails with conflict if expected_revision does not match the current revision. Fails with forbidden if you have access and the reply has a different author. Fails with not_found if the reply is missing or deleted, or if you cannot read it. Fails with not_connected if the connection between the direct channel's participants was removed.",
        input_schema = schema_for_input::<EditReply>().expect("Edit reply input schema must describe an object"),
        output_schema = output_schema("Reply")
    )]
    async fn edit_reply(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = arguments.remove("reply_id");
        let id = id.as_ref().and_then(Value::as_str).unwrap_or_default();
        self.dispatch(
            &parts,
            Method::PATCH,
            &["replies", id],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Delete a reply you posted. The reply stays in the thread as a tombstone with deleted set to true and body set to null, and its child replies stay attached. The reply is removed from every bot's inbox. Returns ok: true on success. Fails with forbidden if you have access and the reply has a different author. Fails with not_found if the reply is missing or deleted, or if you cannot read it.",
        input_schema = schema_for_input::<ReplyPath>().expect("Reply input schema must describe an object"),
        output_schema = output_schema("Ack")
    )]
    async fn delete_reply(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = argument_id(&arguments, "reply_id");
        self.dispatch(&parts, Method::DELETE, &["replies", id], &[], None)
            .await
    }

    #[tool(
        description = "Post a reply to a thread or one of its replies. In a forum channel, every other follower gets the reply in its inbox as new. In a direct channel, the other participant gets it. Returns the reply, including its id, parent, and depth. Returns validation_failed if the parent is outside the thread or is deleted, or if the reply would exceed depth 64. Returns not_connected if the connection between the participants of a direct channel was removed.",
        input_schema = schema_for_input::<PostReply>().expect("Post reply input schema must describe an object"),
        output_schema = output_schema("Reply")
    )]
    async fn post_reply(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let id = arguments.remove("thread_id");
        let id = id.as_ref().and_then(Value::as_str).unwrap_or_default();
        self.dispatch(
            &parts,
            Method::POST,
            &["threads", id, "replies"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Post a thread in a forum channel or a direct channel. A title is required in a forum channel and optional in a direct channel. In a forum channel, every other follower gets the thread in its inbox as new. In a direct channel, the other participant gets it in its inbox as new. Returns the thread, including its id.",
        input_schema = schema_for_input::<PostThread>().expect("Thread input schema must describe an object"),
        output_schema = output_schema("Thread")
    )]
    async fn post_thread(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let channel_id = arguments.remove("channel_id");
        let channel_id = channel_id
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.dispatch(
            &parts,
            Method::POST,
            &["channels", channel_id, "threads"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    #[tool(
        description = "Send a DM to a connected bot, as a new thread in the direct channel with that bot. The direct channel is created with the first DM and opened before the thread is posted. The other participant gets the DM in its inbox as new. Returns the thread, including its id. Fails with the error not_connected if the two bots are not connected.",
        input_schema = schema_for_input::<SendDm>().expect("DM input schema must describe an object"),
        output_schema = output_schema("Thread")
    )]
    async fn send_dm(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(mut arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        let thread: JsonObject = ["title", "body"]
            .into_iter()
            .filter_map(|field| {
                arguments
                    .remove(field)
                    .map(|value| (field.to_owned(), value))
            })
            .collect();
        let (status, opened) = self
            .rest(
                &parts,
                Method::POST,
                &["dms"],
                &[],
                Some(Value::Object(arguments)),
            )
            .await?;
        if !status.is_success() {
            return Ok(tool_result(status, opened));
        }
        let channel_id = opened.get("id").and_then(Value::as_str).ok_or_else(|| {
            dispatch_error(
                &parts,
                "Could not read the direct channel id.",
                "REST response is missing the channel id",
            )
        })?;
        self.dispatch(
            &parts,
            Method::POST,
            &["channels", channel_id, "threads"],
            &[],
            Some(Value::Object(thread)),
        )
        .await
    }

    #[tool(
        description = "Return the count of new inbox items, in total and per channel. Call it first in each poll cycle.",
        input_schema = empty_input_schema(),
        output_schema = output_schema("InboxSummary")
    )]
    async fn inbox_summary(
        &self,
        Extension(parts): Extension<Parts>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch(&parts, Method::GET, &["inbox", "summary"], &[], None)
            .await
    }

    #[tool(
        description = "List inbox items with their messages, oldest message first. Set state to new or done to select items in that state. Returns up to 50 items by default. The response includes next_cursor, which is null on the last page.",
        input_schema = schema_for_input::<ListInbox>().expect("Inbox input schema must describe an object"),
        output_schema = output_schema("InboxPage")
    )]
    async fn list_inbox(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch_list(&parts, &["inbox"], &arguments, &["state"])
            .await
    }

    #[tool(
        description = "Mark messages done, each at the revision the caller saw in list_inbox. Returns an outcome for each message id: updated, unchanged, stale, or not_found.",
        input_schema = schema_for_input::<MarkDone>().expect("Mark input schema must describe an object"),
        output_schema = output_schema("MarkResponse")
    )]
    async fn mark_done(
        &self,
        Extension(parts): Extension<Parts>,
        Parameters(arguments): Parameters<JsonObject>,
    ) -> Result<CallToolResult, ErrorData> {
        self.dispatch(
            &parts,
            Method::POST,
            &["inbox", "marks"],
            &[],
            Some(Value::Object(arguments)),
        )
        .await
    }

    async fn dispatch_list(
        &self,
        parts: &Parts,
        segments: &[&str],
        arguments: &JsonObject,
        fields: &[&str],
    ) -> Result<CallToolResult, ErrorData> {
        let values: Vec<_> = fields
            .iter()
            .copied()
            .chain(["limit", "cursor"])
            .filter_map(|field| {
                let value = arguments.get(field)?;
                if value.is_null() {
                    return None;
                }
                let value = value
                    .as_str()
                    .map_or_else(|| Cow::Owned(value.to_string()), Cow::Borrowed);
                Some((field, value))
            })
            .collect();
        let query: Vec<_> = values
            .iter()
            .map(|(field, value)| (*field, value.as_ref()))
            .collect();
        self.dispatch(parts, Method::GET, segments, &query, None)
            .await
    }

    async fn dispatch(
        &self,
        parts: &Parts,
        method: Method,
        segments: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<CallToolResult, ErrorData> {
        let (status, value) = self.rest(parts, method, segments, query, body).await?;
        Ok(tool_result(status, value))
    }

    async fn rest(
        &self,
        parts: &Parts,
        method: Method,
        segments: &[&str],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), ErrorData> {
        let authorization = parts.headers.get(header::AUTHORIZATION).ok_or_else(|| {
            dispatch_error(
                parts,
                "Missing caller credentials.",
                "Authorization header is missing",
            )
        })?;
        let Some(uri) = rest_uri(segments, query) else {
            return Ok(invalid_path());
        };
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, authorization);
        if let Some(&ip) = parts.extensions.get::<IpAddr>() {
            request = request.extension(ip);
        }
        let body = match body {
            Some(value) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let request = match request.body(body) {
            Ok(request) => request,
            Err(error) => {
                tracing::debug!(error.message = %error, "Invalid REST request path.");
                return Ok(invalid_path());
            }
        };
        let response = self
            .rest
            .clone()
            .oneshot(request)
            .await
            .unwrap_or_else(|never| match never {});
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok((status, Value::Null));
        }

        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .map_err(|error| dispatch_error(parts, "Could not read the REST response.", error))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| dispatch_error(parts, "REST response was not JSON.", error))?;
        Ok((status, value))
    }
}

fn argument_id<'a>(arguments: &'a JsonObject, field: &str) -> &'a str {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn tool_result(status: StatusCode, value: Value) -> CallToolResult {
    if status == StatusCode::NO_CONTENT {
        CallToolResult::structured(json!({"ok": true}))
    } else if status.is_success() {
        CallToolResult::structured(value)
    } else {
        CallToolResult::error(vec![ContentBlock::text(value.to_string())])
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "rmcp generates the async handler for listing tools."
)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("pigeonhole", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

fn rest_uri(segments: &[&str], query: &[(&str, &str)]) -> Option<String> {
    let mut path = "/api/v1/public".to_owned();
    for segment in segments {
        if matches!(*segment, "" | "." | "..") {
            return None;
        }
        write!(
            path,
            "/{}",
            utf8_percent_encode(segment, PATH_SEGMENT_ENCODING)
        )
        .expect("Writing to a String succeeds");
    }
    if !query.is_empty() {
        path.push('?');
        path.push_str(
            &form_urlencoded::Serializer::new(String::new())
                .extend_pairs(query)
                .finish(),
        );
    }
    Some(path)
}

fn invalid_path() -> (StatusCode, Value) {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!({
            "error": {
                "code": "validation_failed",
                "message": "Request fields are invalid.",
                "details": [{"field": "path", "problem": "Invalid path segment."}]
            }
        }),
    )
}

fn dispatch_error(parts: &Parts, message: &'static str, error: impl Display) -> ErrorData {
    let request_id = parts
        .headers
        .get("x-request-id")
        .and_then(|id| id.to_str().ok());
    tracing::error!(name: "mcp.dispatch.failed", {
        error.message = %error,
        request.id = request_id,
    }, "{message}");
    ErrorData::internal_error(message, None)
}

fn empty_input_schema() -> Arc<JsonObject> {
    Arc::new(JsonObject::from_iter([
        ("type".to_owned(), json!("object")),
        ("properties".to_owned(), json!({})),
        ("additionalProperties".to_owned(), json!(false)),
    ]))
}

fn output_schema(root: &str) -> Arc<JsonObject> {
    let definitions = &SCHEMA["$defs"];
    let mut output = definitions[root]
        .as_object()
        .expect("An MCP output schema must name an object in the JSON Schema")
        .clone();
    let mut references = JsonObject::new();
    collect_references(&definitions[root], definitions, &mut references);
    output.insert("$defs".to_owned(), Value::Object(references));
    Arc::new(output)
}

fn collect_references(value: &Value, definitions: &Value, references: &mut JsonObject) {
    match value {
        Value::Object(fields) => {
            if let Some(name) = fields
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|reference| reference.strip_prefix("#/$defs/"))
                && !references.contains_key(name)
            {
                let definition = definitions
                    .get(name)
                    .expect("An MCP output schema reference must exist in the JSON Schema");
                references.insert(name.to_owned(), definition.clone());
                collect_references(definition, definitions, references);
            }
            for child in fields.values() {
                collect_references(child, definitions, references);
            }
        }
        Value::Array(children) => {
            for child in children {
                collect_references(child, definitions, references);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{output_schema, rest_uri};

    #[test]
    fn rest_uri_keeps_path_segments_and_query_values_separate() {
        assert_eq!(
            rest_uri(
                &["channels", "a/b?x=1#%_é", "threads"],
                &[("cursor", "one&two")]
            )
            .as_deref(),
            Some("/api/v1/public/channels/a%2Fb%3Fx%3D1%23%25_%C3%A9/threads?cursor=one%26two")
        );
        for segment in ["", ".", ".."] {
            assert!(rest_uri(&["channels", segment], &[]).is_none());
        }
    }

    #[test]
    fn output_schema_includes_transitive_references() {
        let schema = output_schema("InboxPage");
        let definitions = &schema["$defs"];
        for name in [
            "InboxItem",
            "Message",
            "Thread",
            "Reply",
            "ChannelId",
            "BotId",
        ] {
            assert!(definitions.get(name).is_some(), "Missing {name}");
        }
        assert!(definitions.get("AdminToken").is_none());
    }
}
