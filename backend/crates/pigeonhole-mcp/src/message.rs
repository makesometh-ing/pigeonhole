use schemars::JsonSchema;

use crate::page::Page;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ListThreads {
    /// Id of the channel whose threads to list.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    #[serde(flatten)]
    page: Page,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ThreadPath {
    /// Id of the thread.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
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
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ReplyPath {
    /// Id of the reply.
    #[schemars(regex(pattern = "^reply_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    reply_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct PostReply {
    /// Id of the thread in which to reply.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
    /// Id of the parent in this thread. Defaults to the thread id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        regex(pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$")
    )]
    parent_id: Option<String>,
    /// Reply body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
// The thread id and at least one other field. The REST API checks for a title or body.
#[schemars(extend("minProperties" = 2))]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct EditThread {
    /// Id of the caller's thread to edit.
    #[schemars(regex(pattern = "^thread_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    thread_id: String,
    /// New title, 1 to 200 Unicode code points. Provide a title, a body, or both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        length(min = 1, max = 200),
        regex(pattern = r"^[^\u0000]*$")
    )]
    title: Option<String>,
    /// New body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        length(min = 1, max = 32000),
        regex(pattern = r"^[^\u0000]*$")
    )]
    body: Option<String>,
    /// Revision the caller saw. The edit fails with conflict if it differs from the current revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64", range(min = 1))]
    expected_revision: Option<i64>,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct EditReply {
    /// Id of the caller's reply to edit.
    #[schemars(regex(pattern = "^reply_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    reply_id: String,
    /// New body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
    /// Revision the caller saw. The edit fails with conflict if it differs from the current revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "i64", range(min = 1))]
    expected_revision: Option<i64>,
}
