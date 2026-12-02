//! Thread posting, including the access check and receipt creation.

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{channel, message, receipt};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbBackend, DbErr, EntityTrait,
    QueryFilter, QuerySelect, Set, Statement, TransactionTrait,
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
pub(crate) struct CreateThread {
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    body: String,
}

#[derive(Serialize)]
struct Thread {
    id: ThreadId,
    kind: String,
    channel_id: ChannelId,
    author_id: Option<BotId>,
    title: Option<String>,
    body: String,
    revision: i32,
    deleted: bool,
    reply_count: i32,
    #[serde(serialize_with = "optional_timestamp")]
    last_reply_at: Option<DateTime<Utc>>,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    edited_at: Option<DateTime<Utc>>,
}

impl From<message::Model> for Thread {
    fn from(row: message::Model) -> Self {
        Self {
            id: ThreadId::from_uuid(row.id),
            kind: row.kind,
            channel_id: ChannelId::from_uuid(row.channel_id),
            author_id: row.author_id.map(BotId::from_uuid),
            title: row.title,
            body: row.body,
            revision: row.revision,
            deleted: row.deleted_at.is_some(),
            reply_count: row.reply_count,
            last_reply_at: row.last_reply_at,
            created_at: row.created_at,
            edited_at: row.edited_at,
        }
    }
}

pub(crate) async fn post(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    Path(channel_id): Path<String>,
    ApiJson(request): ApiJson<CreateThread>,
) -> Result<Response, ApiError> {
    let channel_id = channel_id.parse::<ChannelId>().map_err(|_error| {
        ApiError::validation(vec![FieldError {
            field: "channel_id".to_owned(),
            problem: "Must be a channel TypeID.".into(),
        }])
    })?;
    request.validate()?;

    let transaction = state
        .db
        .begin()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    channel::Entity::find_by_id(channel_id.uuid())
        .filter(channel::Column::DeletedAt.is_null())
        .filter(channel::Column::Audience.eq(channel::Audience::Everyone))
        .lock_shared()
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;

    let row = insert_thread(&transaction, channel_id, caller.id, request)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::CREATED, Thread::from(row)))
}

/// Inserts the thread and its receipts after the channel is locked and access is checked.
async fn insert_thread(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    author: BotId,
    request: CreateThread,
) -> Result<message::Model, DbErr> {
    let id = ThreadId::from_uuid(Uuid::now_v7());
    let row = message::Entity::insert(message::ActiveModel {
        id: Set(id.uuid()),
        kind: Set("thread".to_owned()),
        channel_id: Set(channel_id.uuid()),
        thread_id: Set(id.uuid()),
        depth: Set(0),
        author_id: Set(Some(author.uuid())),
        title: Set(request.title),
        body: Set(request.body),
        created_at: Set(Utc::now()),
        ..Default::default()
    })
    .exec_with_returning(transaction)
    .await?;
    insert_receipts(transaction, &row).await?;
    Ok(row)
}

async fn insert_receipts(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    transaction
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO receipts (bot_id, message_id, channel_id, state, received_at)
             SELECT id, $1, $2, $3, $4 FROM bots WHERE id IS DISTINCT FROM $5",
            [
                message.id.into(),
                message.channel_id.into(),
                receipt::State::New.to_value().into(),
                message.created_at.into(),
                message.author_id.into(),
            ],
        ))
        .await?;
    Ok(())
}

impl CreateThread {
    fn validate(&self) -> Result<(), ApiError> {
        // See spec section 5.6 for the text limits.
        let title_error = match self.title.as_deref() {
            Some(title) => text_error("title", title, 1, 200),
            None => Some(FieldError {
                field: "title".to_owned(),
                problem: "A forum thread needs a title.".into(),
            }),
        };
        let errors: Vec<_> = [title_error, text_error("body", &self.body, 1, 32_000)]
            .into_iter()
            .flatten()
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::validation(errors))
        }
    }
}
