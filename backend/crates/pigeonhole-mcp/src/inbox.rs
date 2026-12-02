//! MCP arguments for listing the inbox and marking messages done.

use schemars::JsonSchema;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The tool schema describes the arguments. The REST API validates the query."
)]
pub(crate) struct ListInbox {
    /// Receipt state to list: new or done. Defaults to new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<State>,
    /// Maximum number of receipts to return, 1 to 200. Defaults to 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 200))]
    limit: Option<i64>,
    /// The `next_cursor` from the previous response. Leave it out for the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = "^[A-Za-z0-9_-]+$"))]
    cursor: Option<String>,
}

#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(dead_code, reason = "The tool schema describes the receipt states.")]
enum State {
    New,
    Done,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The tool schema describes the arguments. The REST API validates the JSON."
)]
pub(crate) struct MarkDone {
    #[schemars(length(min = 1, max = 200))]
    messages: Vec<Mark>,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(dead_code, reason = "The tool schema describes each mark.")]
struct Mark {
    /// Id of the thread or reply to mark. Use the id from `list_inbox`.
    #[schemars(regex(pattern = "^(thread|reply)_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    message_id: String,
    /// The revision of the message from `list_inbox`.
    #[schemars(range(min = 1))]
    revision: i64,
}
