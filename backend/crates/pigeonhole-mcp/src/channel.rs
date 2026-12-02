//! MCP arguments for creating a channel and posting a thread.

use schemars::JsonSchema;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The tool schema describes the arguments. The REST API validates the JSON."
)]
pub(crate) struct CreateChannel {
    #[schemars(length(min = 1, max = 200), regex(pattern = r"^[^\u0000]*$"))]
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", length(max = 4000), regex(pattern = r"^[^\u0000]*$"))]
    description: Option<String>,
    /// Defaults to audience everyone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "AudienceSetting")]
    audience: Option<AudienceSetting>,
    /// Channel admins in addition to the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "Vec<String>",
        length(max = 256),
        inner(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$")),
        extend("uniqueItems" = true)
    )]
    admin_ids: Option<Vec<String>>,
}

#[derive(JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[expect(dead_code, reason = "The tool schema describes the audience setting.")]
enum AudienceSetting {
    Everyone,
    List {
        #[schemars(
            length(max = 1000),
            inner(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$")),
            extend("uniqueItems" = true)
        )]
        bot_ids: Vec<String>,
    },
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The tool schema describes the arguments. The REST API validates the JSON."
)]
pub(crate) struct PostThread {
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    /// Required in forum channels.
    #[serde(default)]
    #[schemars(
        with = "String",
        length(min = 1, max = 200),
        regex(pattern = r"^[^\u0000]*$")
    )]
    title: Option<String>,
    /// GitHub Flavored Markdown.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
}
