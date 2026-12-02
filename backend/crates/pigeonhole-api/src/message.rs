use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId, MessageId, ReplyId, ThreadId};
use pigeonhole_entity::inbox_item;
use pigeonhole_entity::message::{self, MessageKind};
use sea_orm::sea_query::{Expr, ExprTrait, LockType};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect, QueryTrait, Select, Set,
};
use serde::Deserialize;
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::auth::Access;
use crate::body::{ApiJson, ApiPath, present, text_error};
use crate::channel::{lock_for_message_write, lock_live};
use crate::error::{ApiError, FieldError};
use crate::posting;
use crate::reply::Reply;
use crate::thread::Thread;
use crate::write::begin_write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MessageChanges {
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    body: Option<String>,
    #[serde(default, deserialize_with = "present")]
    expected_revision: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateReply {
    body: String,
    #[serde(default, deserialize_with = "present")]
    expected_revision: Option<i64>,
}

pub(crate) async fn edit_thread(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ThreadId>,
    ApiJson(request): ApiJson<MessageChanges>,
) -> Result<Response, ApiError> {
    if request.title.is_none() && request.body.is_none() {
        return Err(ApiError::invalid_field("body", "Provide a title or body."));
    }
    let row = edit(&state, &access, MessageId::Thread(id), request, &request_id).await?;
    Ok(crate::json(StatusCode::OK, Thread::from(row)))
}

pub(crate) async fn edit_reply(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ReplyId>,
    ApiJson(request): ApiJson<UpdateReply>,
) -> Result<Response, ApiError> {
    let changes = MessageChanges {
        title: None,
        body: Some(request.body),
        expected_revision: request.expected_revision,
    };
    let row = edit(&state, &access, MessageId::Reply(id), changes, &request_id).await?;
    let reply = Reply::try_from(row).map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(crate::json(StatusCode::OK, reply))
}

pub(crate) async fn delete_thread(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ThreadId>,
) -> Result<Response, ApiError> {
    delete(&state, &access, MessageId::Thread(id), &request_id).await
}

pub(crate) async fn delete_reply(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ReplyId>,
) -> Result<Response, ApiError> {
    delete(&state, &access, MessageId::Reply(id), &request_id).await
}

async fn edit(
    state: &AppState,
    access: &Access,
    id: MessageId,
    changes: MessageChanges,
    request_id: &RequestId,
) -> Result<message::Model, ApiError> {
    changes.validate()?;
    let internal = |error| ApiError::internal(request_id, error);
    let transaction = begin_write(&state.db).await.map_err(internal)?;
    let channel_id = message_channel(&transaction, id, request_id).await?;
    let caller = access.bot_id();
    let author = caller.map_or(posting::Author::Operator(None), posting::Author::Caller);
    posting::lock_channel(&transaction, channel_id, author, request_id, || {
        not_found(id)
    })
    .await?;
    let row = live_message(id)
        .lock(LockType::NoKeyUpdate)
        .one(&transaction)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found(id))?;
    if let Some(caller) = caller {
        require_author(&row, caller)?;
    }
    if changes
        .expected_revision
        .is_some_and(|expected| expected != i64::from(row.revision))
    {
        return Err(ApiError::revision_conflict());
    }
    let revision = row.revision.checked_add(1).ok_or_else(|| {
        ApiError::internal(request_id, format_args!("Revision overflow for {id}."))
    })?;
    let now = Utc::now();
    let mut update = message::ActiveModel {
        id: Set(row.id),
        revision: Set(revision),
        edited_at: Set(Some(now)),
        ..Default::default()
    };
    if let Some(title) = changes.title {
        update.title = Set(Some(title));
    }
    if let Some(body) = changes.body {
        update.body = Set(body);
    }
    let edited = update.update(&transaction).await.map_err(internal)?;
    inbox_item::Entity::update_many()
        .set(inbox_item::ActiveModel {
            state: Set(inbox_item::State::New),
            done_at: Set(None),
            received_at: Set(now),
            ..Default::default()
        })
        .filter(inbox_item::Column::MessageId.eq(row.id))
        .exec(&transaction)
        .await
        .map_err(internal)?;
    transaction.commit().await.map_err(internal)?;
    access.audit(state, &[&channel_id, &id]);
    Ok(edited)
}

async fn delete(
    state: &AppState,
    access: &Access,
    id: MessageId,
    request_id: &RequestId,
) -> Result<Response, ApiError> {
    let internal = |error| ApiError::internal(request_id, error);
    let transaction = begin_write(&state.db).await.map_err(internal)?;
    let channel_id = message_channel(&transaction, id, request_id).await?;
    let caller = access.bot_id();
    let lock = if let Some(caller) = caller {
        lock_for_message_write(&transaction, channel_id, caller, request_id).await
    } else {
        lock_live(&transaction, channel_id, LockType::NoKeyUpdate, request_id).await
    };
    lock.map_err(|error| channel_write_error(id, error))?;
    let row = live_message(id)
        .one(&transaction)
        .await
        .map_err(internal)?
        .ok_or_else(|| not_found(id))?;
    if let Some(caller) = caller {
        require_author(&row, caller)?;
    }

    let (deleted, locked) = match id {
        MessageId::Thread(_) => {
            let thread = message::Column::ThreadId.eq(row.id);
            (thread.clone(), thread)
        }
        MessageId::Reply(_) => (
            message::Column::Id.eq(row.id),
            message::Column::Id.is_in([row.id, row.thread_id]),
        ),
    };
    // Lock the messages in id order. A mark locks them in the same order.
    // A request waits while the other holds a lock on the same message.
    message::Entity::find()
        .filter(locked)
        .filter(message::Column::DeletedAt.is_null())
        .select_only()
        .column(message::Column::Id)
        .order_by_asc(message::Column::Id)
        .lock(LockType::NoKeyUpdate)
        .into_tuple::<Uuid>()
        .all(&transaction)
        .await
        .map_err(internal)?;

    let mut update = message::ActiveModel {
        deleted_at: Set(Some(Utc::now())),
        ..Default::default()
    };
    if let MessageId::Thread(_) = id {
        update.reply_count = Set(0);
    }
    message::Entity::update_many()
        .set(update)
        .filter(deleted.clone())
        .filter(message::Column::DeletedAt.is_null())
        .exec(&transaction)
        .await
        .map_err(internal)?;
    if let MessageId::Reply(_) = id {
        message::Entity::update_many()
            .col_expr(
                message::Column::ReplyCount,
                Expr::col(message::Column::ReplyCount).sub(1),
            )
            .filter(message::Column::Id.eq(row.thread_id))
            .exec(&transaction)
            .await
            .map_err(internal)?;
    }
    inbox_item::Entity::delete_many()
        .filter(
            inbox_item::Column::MessageId.in_subquery(
                message::Entity::find()
                    .filter(deleted)
                    .select_only()
                    .column(message::Column::Id)
                    .into_query(),
            ),
        )
        .exec(&transaction)
        .await
        .map_err(internal)?;
    transaction.commit().await.map_err(internal)?;
    access.audit(state, &[&channel_id, &id]);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn message_channel(
    transaction: &DatabaseTransaction,
    id: MessageId,
    request_id: &RequestId,
) -> Result<ChannelId, ApiError> {
    live_message(id)
        .select_only()
        .column(message::Column::ChannelId)
        .into_tuple::<Uuid>()
        .one(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .map(ChannelId::from_uuid)
        .ok_or_else(|| not_found(id))
}

fn channel_write_error(id: MessageId, error: ApiError) -> ApiError {
    if error.is_not_found() {
        not_found(id)
    } else {
        error
    }
}

fn live_message(id: MessageId) -> Select<message::Entity> {
    let kind = match id {
        MessageId::Thread(_) => MessageKind::Thread,
        MessageId::Reply(_) => MessageKind::Reply,
    };
    message::Entity::find_by_id(id.uuid())
        .filter(message::Column::Kind.eq(kind))
        .filter(message::Column::DeletedAt.is_null())
}

fn require_author(message: &message::Model, caller: BotId) -> Result<(), ApiError> {
    if message.author_id == Some(caller.uuid()) {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "Only the author can edit or delete this message.",
        ))
    }
}

fn not_found(id: MessageId) -> ApiError {
    match id {
        MessageId::Thread(_) => ApiError::thread_not_found(),
        MessageId::Reply(_) => ApiError::reply_not_found(),
    }
}

impl MessageChanges {
    fn validate(&self) -> Result<(), ApiError> {
        let errors: Vec<_> = [
            self.title
                .as_deref()
                .and_then(|title| text_error("title", title, 1, 200)),
            self.body
                .as_deref()
                .and_then(|body| text_error("body", body, 1, 32_000)),
            self.expected_revision
                .filter(|&revision| revision < 1)
                .map(|_| FieldError {
                    field: "expected_revision".to_owned(),
                    problem: "Must be at least 1.".into(),
                }),
        ]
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
