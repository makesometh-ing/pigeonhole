use schemars::JsonSchema;

use crate::page::Page;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ListInbox {
    /// List inbox items in this state. Use new or done. The default is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<State>,
    #[serde(flatten)]
    page: Page,
}

#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(
    dead_code,
    reason = "The enum exists for its derived JSON Schema. Its variants are never constructed."
)]
enum State {
    New,
    Done,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct MarkDone {
    #[schemars(length(min = 1, max = 200))]
    messages: Vec<Mark>,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
struct Mark {
    /// Id of the thread or reply to mark. Use the id from `list_inbox`.
    #[schemars(regex(pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    message_id: String,
    /// The revision of the message from `list_inbox`.
    #[schemars(range(min = 1))]
    revision: i64,
}
