use schemars::JsonSchema;

#[derive(JsonSchema)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct Page {
    /// Maximum number of results to return, 1 to 200. Defaults to 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 200), extend("default" = 50))]
    limit: Option<i64>,
    /// The `next_cursor` from the previous response. Leave it out for the first page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(regex(pattern = "^[A-Za-z0-9_-]+$"))]
    cursor: Option<String>,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ListPage {
    #[serde(flatten)]
    page: Page,
}
