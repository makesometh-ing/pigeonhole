use axum::Extension;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, SecondsFormat, Utc};
use pigeonhole_domain::BotId;
use pigeonhole_entity::bot;
use sea_orm::{ConnectionTrait, EntityTrait, Select};
use serde::{Serialize, Serializer};
use tower_http::request_id::RequestId;

use crate::AppState;
use crate::error::ApiError;
use crate::page::{PageQuery, PageRequest};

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

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_error| ApiError::bad_query())?;
    let page = query.parse()?;
    list_response(bot::Entity::find(), &page, &state.db, &request_id).await
}

pub(crate) async fn require_registered(
    db: &impl ConnectionTrait,
    id: BotId,
    request_id: &RequestId,
) -> Result<bot::Model, ApiError> {
    bot::Entity::find_by_id(id.uuid())
        .one(db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::bot_not_found)
}

pub(crate) async fn list_response(
    bots: Select<bot::Entity>,
    page: &PageRequest,
    db: &impl ConnectionTrait,
    request_id: &RequestId,
) -> Result<Response, ApiError> {
    let page = page
        .fetch(
            &mut bots.cursor_by(bot::Column::Id),
            db,
            request_id,
            |row| row.id,
        )
        .await?;
    Ok(super::json(StatusCode::OK, page.map(Bot::from)))
}

pub(crate) fn timestamp<S: Serializer>(
    value: &DateTime<Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&timestamp_text(value))
}

#[expect(clippy::ref_option, reason = "Serde passes the field by reference.")]
pub(crate) fn optional_timestamp<S: Serializer>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().map(timestamp_text).serialize(serializer)
}

fn timestamp_text(value: &DateTime<Utc>) -> String {
    value.to_rfc3339_opts(SecondsFormat::Millis, true)
}
