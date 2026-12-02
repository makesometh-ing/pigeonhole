use axum::Extension;
use axum::extract::{MatchedPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId, ThreadId};
use pigeonhole_entity::{channel, message};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter, QuerySelect, QueryTrait,
    Select, Set,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::audit::{self, AffectedIds};
use crate::auth::Access;
use crate::body::{ApiJson, ApiPath, ApiQuery, present, text_error};
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::channel::{require_visible, visible_channels};
use crate::error::ApiError;
use crate::page::PageQuery;
use crate::posting::{self, Author};
use crate::write::begin_write;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateThread {
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdminCreateThread {
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    body: String,
    #[serde(default, deserialize_with = "present")]
    as_bot_id: Option<BotId>,
}

#[derive(Serialize)]
pub(crate) struct Thread {
    id: ThreadId,
    kind: message::MessageKind,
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

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(thread_id): ApiPath<ThreadId>,
) -> Result<Response, ApiError> {
    let row = visible_threads(access.bot_id(), false)
        .filter(message::Column::Id.eq(thread_id.uuid()))
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::thread_not_found)?;
    Ok(super::json(StatusCode::OK, Thread::from(row)))
}

#[derive(Deserialize)]
pub(crate) struct ThreadQuery {
    include_deleted: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiQuery(query): ApiQuery<ThreadQuery>,
) -> Result<Response, ApiError> {
    let page_request = query.page.parse()?;
    let include_deleted = access.include_deleted(query.include_deleted.as_deref())?;
    let caller = access.bot_id();
    require_visible(&state.db, channel_id, caller, include_deleted, &request_id).await?;
    let mut cursor = visible_threads(caller, include_deleted)
        .filter(message::Column::ChannelId.eq(channel_id.uuid()))
        .cursor_by(message::Column::Id);
    let page = page_request
        .fetch(cursor.desc(), &state.db, &request_id, |row| row.id)
        .await?;
    Ok(super::json(StatusCode::OK, page.map(Thread::from)))
}

fn threads() -> Select<message::Entity> {
    message::Entity::find().filter(message::Column::Kind.eq(message::MessageKind::Thread))
}

pub(crate) fn live_threads() -> Select<message::Entity> {
    threads().filter(message::Column::DeletedAt.is_null())
}

pub(crate) fn readable_threads(caller: BotId) -> Select<message::Entity> {
    visible_threads(Some(caller), false)
}

pub(crate) fn visible_threads(
    caller: Option<BotId>,
    include_deleted: bool,
) -> Select<message::Entity> {
    let threads = if include_deleted {
        threads()
    } else {
        live_threads()
    };
    threads.filter(
        message::Column::ChannelId.in_subquery(
            visible_channels(caller, include_deleted)
                .select_only()
                .column(channel::Column::Id)
                .into_query(),
        ),
    )
}

pub(crate) async fn post(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(request): ApiJson<CreateThread>,
) -> Result<Response, ApiError> {
    let row = create(
        channel_id,
        Author::Caller(caller.id),
        request,
        &state,
        &request_id,
    )
    .await?;
    Ok(super::json(StatusCode::CREATED, Thread::from(row)))
}

pub(crate) async fn post_as_operator(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    route: MatchedPath,
    ApiPath(channel_id): ApiPath<ChannelId>,
    ApiJson(request): ApiJson<AdminCreateThread>,
) -> Result<Response, ApiError> {
    let AdminCreateThread {
        title,
        body,
        as_bot_id,
    } = request;
    let request = CreateThread { title, body };
    let row = create(
        channel_id,
        Author::Operator(as_bot_id),
        request,
        &state,
        &request_id,
    )
    .await?;
    let thread = Thread::from(row);
    audit::write(
        &state.operator,
        route.as_str(),
        AffectedIds::Thread {
            channel_id,
            thread_id: thread.id,
        },
        as_bot_id,
    );
    Ok(super::json(StatusCode::CREATED, thread))
}

async fn create(
    channel_id: ChannelId,
    author: Author,
    request: CreateThread,
    state: &AppState,
    request_id: &RequestId,
) -> Result<message::Model, ApiError> {
    request.validate()?;

    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    let channel = posting::lock_channel(
        &transaction,
        channel_id,
        author,
        request_id,
        ApiError::channel_not_found,
    )
    .await?;
    if channel.kind == channel::ChannelKind::Forum && request.title.is_none() {
        return Err(ApiError::invalid_field(
            "title",
            "Title is required for a thread in a forum channel.",
        ));
    }

    let row = insert_thread(&transaction, channel_id, author.id(), request)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    Ok(row)
}

/// Inserts a thread and its inbox items.
///
/// The caller must hold the channel lock until the transaction commits.
async fn insert_thread(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    author: Option<BotId>,
    request: CreateThread,
) -> Result<message::Model, DbErr> {
    let id = ThreadId::from_uuid(Uuid::now_v7());
    let row = message::Entity::insert(message::ActiveModel {
        id: Set(id.uuid()),
        kind: Set(message::MessageKind::Thread),
        channel_id: Set(channel_id.uuid()),
        thread_id: Set(id.uuid()),
        depth: Set(0),
        author_id: Set(author.map(|id| id.uuid())),
        title: Set(request.title),
        body: Set(request.body),
        created_at: Set(Utc::now()),
        ..Default::default()
    })
    .exec_with_returning(transaction)
    .await?;
    posting::record(transaction, &row).await?;
    Ok(row)
}

impl CreateThread {
    fn validate(&self) -> Result<(), ApiError> {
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
