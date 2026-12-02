//! Bot responses and the REST API route for the caller.

use axum::Extension;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use pigeonhole_domain::BotId;
use pigeonhole_entity::bot;
use serde::{Serialize, Serializer};

#[derive(Clone, Serialize)]
pub(crate) struct Bot {
    pub(crate) id: BotId,
    display_name: String,
    description: Option<String>,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    updated_at: DateTime<Utc>,
}

impl From<bot::Model> for Bot {
    fn from(row: bot::Model) -> Self {
        Self {
            id: BotId::from_uuid(row.id),
            display_name: row.display_name,
            description: row.description,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

pub(crate) async fn me(Extension(caller): Extension<Bot>) -> Response {
    super::json(StatusCode::OK, caller)
}

pub(crate) fn timestamp<S: Serializer>(
    value: &DateTime<Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&timestamp_text(value))
}

#[expect(clippy::ref_option, reason = "Serde passes the field by reference")]
pub(crate) fn optional_timestamp<S: Serializer>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().map(timestamp_text).serialize(serializer)
}

fn timestamp_text(value: &DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}
