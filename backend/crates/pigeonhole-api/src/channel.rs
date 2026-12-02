//! Forum channel creation and the channel response.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{channel, channel_admin};
use sea_orm::{
    ActiveEnum, DatabaseConnection, DbErr, EntityTrait, IntoActiveModel, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::{ApiJson, present, text_error};
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::error::{ApiError, FieldError};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateChannel {
    title: String,
    #[serde(default, deserialize_with = "present")]
    description: Option<String>,
    #[serde(default)]
    audience: AudienceSetting,
    #[serde(default)]
    admin_ids: Vec<BotId>,
}

#[derive(Default, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AudienceSetting {
    #[default]
    Everyone,
    List {
        #[serde(rename = "bot_ids")]
        _bot_ids: Vec<BotId>,
    },
}

#[derive(Serialize)]
struct Channel {
    id: ChannelId,
    kind: String,
    title: Option<String>,
    description: Option<String>,
    audience: Option<String>,
    participant_ids: Option<[BotId; 2]>,
    thread_count: u64,
    #[serde(serialize_with = "optional_timestamp")]
    last_message_at: Option<DateTime<Utc>>,
    is_admin: bool,
    following: bool,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "timestamp")]
    updated_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    deleted_at: Option<DateTime<Utc>>,
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(request): ApiJson<CreateChannel>,
) -> Result<Response, ApiError> {
    request.validate(caller.id)?;

    let row = insert_channel(&state.db, caller.id, request)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let channel = Channel {
        id: ChannelId::from_uuid(row.id),
        kind: row.kind,
        title: row.title,
        description: row.description,
        audience: row.audience.map(|audience| audience.to_value()),
        participant_ids: None,
        thread_count: 0,
        last_message_at: row.last_message_at,
        is_admin: true,
        following: true,
        created_at: row.created_at,
        updated_at: row.updated_at,
        deleted_at: row.deleted_at,
    };
    Ok(super::json(StatusCode::CREATED, channel))
}

async fn insert_channel(
    db: &DatabaseConnection,
    caller: BotId,
    request: CreateChannel,
) -> Result<channel::Model, DbErr> {
    let id = ChannelId::from_uuid(Uuid::now_v7());
    let now = Utc::now();
    let row = channel::Model {
        id: id.uuid(),
        kind: "forum".to_owned(),
        title: Some(request.title),
        description: request.description,
        audience: Some(channel::Audience::Everyone),
        dm_bot_low: None,
        dm_bot_high: None,
        last_message_at: None,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };

    let transaction = db.begin().await?;
    let row = channel::Entity::insert(row.into_active_model())
        .exec_with_returning(&transaction)
        .await?;
    channel_admin::Entity::insert(
        channel_admin::Model {
            channel_id: id.uuid(),
            bot_id: caller.uuid(),
            added_at: now,
        }
        .into_active_model(),
    )
    .exec_without_returning(&transaction)
    .await?;
    transaction.commit().await?;
    Ok(row)
}

impl CreateChannel {
    fn validate(&self, caller: BotId) -> Result<(), ApiError> {
        // See spec section 5.6 for the text limits.
        let mut errors: Vec<_> = [
            text_error("title", &self.title, 1, 200),
            self.description
                .as_deref()
                .and_then(|value| text_error("description", value, 0, 4000)),
        ]
        .into_iter()
        .flatten()
        .collect();
        match self.audience {
            AudienceSetting::Everyone => {}
            AudienceSetting::List { .. } => errors.push(FieldError {
                field: "audience".to_owned(),
                problem: "Only the everyone audience is available.".into(),
            }),
        }
        if !self.admin_ids.is_empty() && self.admin_ids != [caller] {
            errors.push(FieldError {
                field: "admin_ids".to_owned(),
                problem: "Only the caller can be named as a channel admin.".into(),
            });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::validation(errors))
        }
    }
}
