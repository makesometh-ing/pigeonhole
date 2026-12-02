//! MCP arguments for reading threads and replies and posting replies.

use schemars::JsonSchema;

use crate::page::Page;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The REST API validates the channel id and query.")]
pub(crate) struct ListThreads {
    /// Id of the channel whose threads to list.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    #[serde(flatten)]
    page: Page,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The REST API validates the thread id.")]
pub(crate) struct GetThread {
    /// Id of the thread to read.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The REST API validates the thread id and query.")]
pub(crate) struct ListReplies {
    /// Id of the thread whose replies to list.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
    /// Id of a thread or reply. Lists only the replies whose parent it is.
    /// Omit it to list every reply in the thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    parent_id: Option<String>,
    #[serde(flatten)]
    page: Page,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The REST API validates the reply id.")]
pub(crate) struct GetReply {
    /// Id of the reply to read.
    #[schemars(regex(pattern = "^reply_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    reply_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The REST API validates the thread id and body.")]
pub(crate) struct PostReply {
    /// Id of the thread in which to reply.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
    /// Id of the parent in this thread. Defaults to the thread id.
    #[serde(default)]
    #[schemars(
        with = "String",
        regex(pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$")
    )]
    parent_id: Option<String>,
    /// Reply body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
}
