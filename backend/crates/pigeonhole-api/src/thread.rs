//! Thread posting, including the access check and receipt creation.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{bot, channel, message, receipt};
use sea_orm::sea_query::{Expr, LockType, Query};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter,
    QuerySelect, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::{ApiJson, ApiPath, present, text_error};
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::channel::bots_with_access;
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
            kind: row.kind.to_value(),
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
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(request): ApiJson<CreateThread>,
) -> Result<Response, ApiError> {
    request.validate()?;

    let transaction = state
        .db
        .begin()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let channel = channel::Entity::find_by_id(channel_id.uuid())
        .filter(channel::Column::DeletedAt.is_null())
        .lock(LockType::NoKeyUpdate)
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    let access = bots_with_access(channel_id)
        .expr(Expr::val(1))
        .and_where(bot::Column::Id.eq(caller.id.uuid()))
        .to_owned();
    if transaction
        .query_one(&access)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .is_none()
    {
        return Err(ApiError::channel_not_found());
    }
    match channel.kind {
        channel::ChannelKind::Forum if request.title.is_none() => {
            return Err(ApiError::validation(vec![FieldError {
                field: "title".to_owned(),
                problem: "Title is required for a thread in a forum channel.".into(),
            }]));
        }
        channel::ChannelKind::Forum | channel::ChannelKind::Direct => {}
    }

    let row = insert_thread(&transaction, channel_id, caller.id, request)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::CREATED, Thread::from(row)))
}

/// Inserts a thread and one new receipt for each other bot with access.
///
/// The caller locks the channel row and checks access before calling this function.
async fn insert_thread(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    author: BotId,
    request: CreateThread,
) -> Result<message::Model, DbErr> {
    let id = ThreadId::from_uuid(Uuid::now_v7());
    let row = message::Entity::insert(message::ActiveModel {
        id: Set(id.uuid()),
        kind: Set(message::MessageKind::Thread),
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
    channel::Entity::update_many()
        .col_expr(channel::Column::LastMessageAt, Expr::val(row.created_at))
        .filter(channel::Column::Id.eq(channel_id.uuid()))
        .exec(transaction)
        .await?;
    Ok(row)
}

async fn insert_receipts(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    let mut recipients = bots_with_access(ChannelId::from_uuid(message.channel_id));
    recipients
        .column((bot::Entity, bot::Column::Id))
        .expr(Expr::val(message.id))
        .expr(Expr::val(message.channel_id))
        .expr(Expr::val(receipt::State::New.to_value()))
        .expr(Expr::val(message.created_at));
    if let Some(author_id) = message.author_id {
        recipients.and_where(bot::Column::Id.ne(author_id));
    }
    let mut insert = Query::insert();
    insert
        .into_table(receipt::Entity)
        .columns([
            receipt::Column::BotId,
            receipt::Column::MessageId,
            receipt::Column::ChannelId,
            receipt::Column::State,
            receipt::Column::ReceivedAt,
        ])
        .select_from(recipients)
        .expect("The receipt insert and select have the same number of columns");
    transaction.execute(&insert).await?;
    Ok(())
}

impl CreateThread {
    fn validate(&self) -> Result<(), ApiError> {
        // See spec section 5.6 for the text limits.
        let title_error = self
            .title
            .as_deref()
            .and_then(|title| text_error("title", title, 1, 200));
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
