use axum::Extension;
use axum::extract::{MatchedPath, State};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId, MessageId, ReplyId, ThreadId};
use pigeonhole_entity::message::{self, MessageKind};
use sea_orm::sea_query::{Expr, ExprTrait, LockType};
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
use crate::error::ApiError;
use crate::page::PageQuery;
use crate::posting::{self, Author};
use crate::thread::{live_threads, readable_threads, visible_threads};
use crate::write::begin_write;

const MAX_DEPTH: i16 = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateReply {
    body: String,
    #[serde(default, deserialize_with = "present")]
    parent_id: Option<MessageId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AdminCreateReply {
    body: String,
    #[serde(default, deserialize_with = "present")]
    parent_id: Option<MessageId>,
    #[serde(default, deserialize_with = "present")]
    as_bot_id: Option<BotId>,
}

#[derive(Deserialize)]
pub(crate) struct ReplyQuery {
    parent_id: Option<String>,
    include_deleted: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

#[derive(Serialize)]
pub(crate) struct Reply {
    id: ReplyId,
    kind: MessageKind,
    channel_id: ChannelId,
    thread_id: ThreadId,
    parent_id: MessageId,
    depth: i16,
    author_id: Option<BotId>,
    body: Option<String>,
    revision: i32,
    deleted: bool,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    edited_at: Option<DateTime<Utc>>,
}

impl TryFrom<message::Model> for Reply {
    type Error = DbErr;

    fn try_from(row: message::Model) -> Result<Self, DbErr> {
        Self::from_row(row, false)
    }
}

impl Reply {
    fn from_row(row: message::Model, show_deleted_body: bool) -> Result<Self, DbErr> {
        let thread_id = ThreadId::from_uuid(row.thread_id);
        let parent = row
            .parent_id
            .ok_or_else(|| DbErr::Custom("Reply is missing its parent id.".to_owned()))?;
        let parent_id = if parent == row.thread_id {
            MessageId::Thread(thread_id)
        } else {
            MessageId::Reply(ReplyId::from_uuid(parent))
        };
        Ok(Self {
            id: ReplyId::from_uuid(row.id),
            kind: row.kind,
            channel_id: ChannelId::from_uuid(row.channel_id),
            thread_id,
            parent_id,
            depth: row.depth,
            author_id: row.author_id.map(BotId::from_uuid),
            body: (show_deleted_body || row.deleted_at.is_none()).then_some(row.body),
            revision: row.revision,
            deleted: row.deleted_at.is_some(),
            created_at: row.created_at,
            edited_at: row.edited_at,
        })
    }
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(reply_id): ApiPath<ReplyId>,
) -> Result<Response, ApiError> {
    let row = visible_replies(access.bot_id(), false)
        .filter(message::Column::Id.eq(reply_id.uuid()))
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::reply_not_found)?;
    let reply = Reply::try_from(row).map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::OK, reply))
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(thread_id): ApiPath<ThreadId>,
    ApiQuery(query): ApiQuery<ReplyQuery>,
) -> Result<Response, ApiError> {
    let page_request = query.page.parse()?;
    let parent_id = query
        .parent_id
        .as_deref()
        .map(parse_parent_id)
        .transpose()?;
    let include_deleted = access.include_deleted(query.include_deleted.as_deref())?;
    let caller = access.bot_id();
    visible_threads(caller, include_deleted)
        .filter(message::Column::Id.eq(thread_id.uuid()))
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::thread_not_found)?;
    let mut replies = visible_replies(caller, include_deleted)
        .filter(message::Column::ThreadId.eq(thread_id.uuid()));
    if let Some(parent_id) = parent_id {
        replies = replies
            .filter(message::Column::ParentId.eq(parent_id.uuid()))
            .filter(
                message::Column::ParentId.in_subquery(
                    parent_in_thread(thread_id, parent_id)
                        .select_only()
                        .column(message::Column::Id)
                        .into_query(),
                ),
            );
    }
    let mut cursor = replies.cursor_by(message::Column::Id);
    let page = page_request
        .fetch(&mut cursor, &state.db, &request_id, |row| row.id)
        .await?;
    let page = page
        .try_map(|row| Reply::from_row(row, include_deleted))
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::OK, page))
}

fn visible_replies(caller: Option<BotId>, include_deleted: bool) -> Select<message::Entity> {
    message::Entity::find()
        .filter(message::Column::Kind.eq(MessageKind::Reply))
        .filter(
            message::Column::ThreadId.in_subquery(
                visible_threads(caller, include_deleted)
                    .select_only()
                    .column(message::Column::Id)
                    .into_query(),
            ),
        )
}

fn parse_parent_id(value: &str) -> Result<MessageId, ApiError> {
    value
        .parse::<ThreadId>()
        .map(MessageId::Thread)
        .or_else(|_| value.parse::<ReplyId>().map(MessageId::Reply))
        .map_err(|_error| ApiError::invalid_field("parent_id", "Must be a thread or reply id."))
}

fn parent_in_thread(thread_id: ThreadId, parent_id: MessageId) -> Select<message::Entity> {
    let kind = match parent_id {
        MessageId::Thread(_) => MessageKind::Thread,
        MessageId::Reply(_) => MessageKind::Reply,
    };
    message::Entity::find_by_id(parent_id.uuid())
        .filter(message::Column::Kind.eq(kind))
        .filter(message::Column::ThreadId.eq(thread_id.uuid()))
}

pub(crate) async fn post(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(thread_id): ApiPath<ThreadId>,
    ApiJson(request): ApiJson<CreateReply>,
) -> Result<Response, ApiError> {
    let reply = create(
        thread_id,
        Author::Caller(caller.id),
        request,
        &state,
        &request_id,
    )
    .await?;
    Ok(super::json(StatusCode::CREATED, reply))
}

pub(crate) async fn post_as_operator(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    route: MatchedPath,
    ApiPath(thread_id): ApiPath<ThreadId>,
    ApiJson(request): ApiJson<AdminCreateReply>,
) -> Result<Response, ApiError> {
    let AdminCreateReply {
        body,
        parent_id,
        as_bot_id,
    } = request;
    let request = CreateReply { body, parent_id };
    let reply = create(
        thread_id,
        Author::Operator(as_bot_id),
        request,
        &state,
        &request_id,
    )
    .await?;
    audit::write(
        &state.operator,
        route.as_str(),
        AffectedIds::Reply {
            channel_id: reply.channel_id,
            thread_id,
            reply_id: reply.id,
            parent_id: reply.parent_id,
        },
        as_bot_id,
    );
    Ok(super::json(StatusCode::CREATED, reply))
}

async fn create(
    thread_id: ThreadId,
    author: Author,
    request: CreateReply,
    state: &AppState,
    request_id: &RequestId,
) -> Result<Reply, ApiError> {
    if let Some(error) = text_error("body", &request.body, 1, 32_000) {
        return Err(ApiError::validation(vec![error]));
    }

    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    let roots = match author {
        Author::Caller(id) => readable_threads(id),
        Author::Operator(_) => live_threads(),
    };
    let root = roots
        .filter(message::Column::Id.eq(thread_id.uuid()))
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::thread_not_found)?;
    let channel_id = ChannelId::from_uuid(root.channel_id);
    posting::lock_channel(
        &transaction,
        channel_id,
        author,
        request_id,
        ApiError::thread_not_found,
    )
    .await?;
    let thread = live_threads()
        .filter(message::Column::Id.eq(thread_id.uuid()))
        .lock(LockType::NoKeyUpdate)
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::thread_not_found)?;

    let parent_id = request.parent_id.unwrap_or(MessageId::Thread(thread_id));
    let parent_depth = if parent_id == MessageId::Thread(thread_id) {
        thread.depth
    } else {
        let parent = parent_in_thread(thread_id, parent_id)
            .one(&transaction)
            .await
            .map_err(|error| ApiError::internal(request_id, error))?
            .ok_or_else(|| {
                ApiError::invalid_field("parent_id", "Parent must be in this thread.")
            })?;
        if parent.deleted_at.is_some() {
            return Err(ApiError::invalid_field("parent_id", "Parent is deleted."));
        }
        parent.depth
    };
    if parent_depth >= MAX_DEPTH {
        return Err(ApiError::invalid_field(
            "parent_id",
            "Reply depth must be at most 64.",
        ));
    }

    let row = insert_reply(
        &transaction,
        &thread,
        parent_id,
        parent_depth + 1,
        author.id(),
        request.body,
    )
    .await
    .map_err(|error| ApiError::internal(request_id, error))?;
    let reply = Reply::try_from(row).map_err(|error| ApiError::internal(request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    Ok(reply)
}

async fn insert_reply(
    transaction: &DatabaseTransaction,
    thread: &message::Model,
    parent_id: MessageId,
    depth: i16,
    author: Option<BotId>,
    body: String,
) -> Result<message::Model, DbErr> {
    let id = ReplyId::from_uuid(Uuid::now_v7());
    let row = message::Entity::insert(message::ActiveModel {
        id: Set(id.uuid()),
        kind: Set(MessageKind::Reply),
        channel_id: Set(thread.channel_id),
        thread_id: Set(thread.id),
        parent_id: Set(Some(parent_id.uuid())),
        depth: Set(depth),
        author_id: Set(author.map(|id| id.uuid())),
        body: Set(body),
        created_at: Set(Utc::now()),
        ..Default::default()
    })
    .exec_with_returning(transaction)
    .await?;
    message::Entity::update_many()
        .col_expr(
            message::Column::ReplyCount,
            Expr::col(message::Column::ReplyCount).add(1),
        )
        .col_expr(message::Column::LastReplyAt, Expr::val(row.created_at))
        .filter(message::Column::Id.eq(thread.id))
        .exec(transaction)
        .await?;
    posting::record(transaction, &row).await?;
    Ok(row)
}
