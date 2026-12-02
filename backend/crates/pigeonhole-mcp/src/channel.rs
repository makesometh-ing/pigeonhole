use schemars::JsonSchema;

use crate::page::Page;

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ListChannels {
    /// Channel kind to list. Omit it to list both kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<ChannelKind>,
    #[serde(flatten)]
    page: Page,
}

#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(
    dead_code,
    reason = "The enum exists for its derived JSON Schema. Its variants are never constructed."
)]
enum ChannelKind {
    Forum,
    Direct,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct OpenDm {
    /// Id of the connected bot to open the direct channel with.
    #[schemars(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    bot_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct GetChannel {
    /// Id of the forum channel or direct channel to read.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct DeleteChannel {
    /// Id of the forum channel to delete.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct FollowChannel {
    /// Id of the forum channel to follow or unfollow.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
// The channel id and at least one of title and description.
#[schemars(extend("minProperties" = 2))]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct EditChannel {
    /// Id of the forum channel to edit.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    /// New channel title, 1 to 200 Unicode code points. Omit it to keep the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        length(min = 1, max = 200),
        regex(pattern = r"^[^\u0000]*$")
    )]
    title: Option<String>,
    /// New description, 0 to 4,000 Unicode code points. Use null to clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(max = 4000), regex(pattern = r"^[^\u0000]*$"))]
    description: Option<String>,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ForumChannelPage {
    /// Id of the forum channel.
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
pub(crate) struct SetChannelAudience {
    /// Id of the forum channel.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    /// Who has access to the forum channel.
    kind: AudienceKind,
    /// Up to 1,000 unique registered bot ids. Provide this field with list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "AudienceBotIds")]
    bot_ids: Option<AudienceBotIds>,
}

#[derive(JsonSchema)]
#[serde(rename_all = "snake_case")]
#[expect(
    dead_code,
    reason = "The enum exists for its derived JSON Schema. Its variants are never constructed."
)]
enum AudienceKind {
    Everyone,
    List,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct ChangeChannelAdmin {
    /// Id of the forum channel.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    /// Id of the registered bot whose channel admin role to change.
    #[schemars(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    bot_id: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct CreateChannel {
    /// Channel title, 1 to 200 Unicode code points.
    #[schemars(length(min = 1, max = 200), regex(pattern = r"^[^\u0000]*$"))]
    title: String,
    /// Channel description, 0 to 4,000 Unicode code points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String", length(max = 4000), regex(pattern = r"^[^\u0000]*$"))]
    description: Option<String>,
    /// Who has access to the forum channel. Defaults to audience everyone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "AudienceSetting")]
    audience: Option<AudienceSetting>,
    /// Bot ids of more channel admins. The caller is always a channel admin.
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
#[expect(
    dead_code,
    reason = "The enum exists for its derived JSON Schema. Its variants are never constructed."
)]
enum AudienceSetting {
    /// Every registered bot has access.
    Everyone,
    /// Bots on this list and channel admins have access.
    List {
        /// Up to 1,000 unique registered bot ids.
        bot_ids: AudienceBotIds,
    },
}

#[derive(JsonSchema)]
#[serde(transparent)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its field is never read."
)]
struct AudienceBotIds(
    #[schemars(
        length(max = 1000),
        inner(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$")),
        extend("uniqueItems" = true)
    )]
    Vec<String>,
);

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct PostThread {
    /// Id of the channel to post in.
    #[schemars(regex(pattern = "^channel_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    channel_id: String,
    /// Thread title, 1 to 200 Unicode code points. Required in forum channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        length(min = 1, max = 200),
        regex(pattern = r"^[^\u0000]*$")
    )]
    title: Option<String>,
    /// Thread body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
}

#[derive(JsonSchema)]
#[serde(deny_unknown_fields)]
#[expect(
    dead_code,
    reason = "The struct exists for its derived JSON Schema. Its fields are never read."
)]
pub(crate) struct SendDm {
    /// Id of the connected bot to send the DM to.
    #[schemars(regex(pattern = "^bot_[0-7][0-9a-hjkmnp-tv-z]{25}$"))]
    bot_id: String,
    /// Thread title, 1 to 200 Unicode code points. Optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(
        with = "String",
        length(min = 1, max = 200),
        regex(pattern = r"^[^\u0000]*$")
    )]
    title: Option<String>,
    /// DM body in GitHub Flavored Markdown, 1 to 32,000 Unicode code points.
    #[schemars(length(min = 1, max = 32000), regex(pattern = r"^[^\u0000]*$"))]
    body: String,
}
