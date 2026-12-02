//! Inbox summaries and pages for the caller.

pub(super) mod mark;

use axum::Extension;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::http::StatusCode;
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId, MessageId, ReplyId, ThreadId};
use pigeonhole_entity::{channel, message, receipt};
use sea_orm::{
    ColumnTrait, DbErr, EntityTrait, FromQueryResult, JoinType, QueryFilter, QueryOrder,
    QuerySelect, RelationTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::error::{ApiError, FieldError};
use crate::thread::Thread;

// See spec section 9.2 for the list limits.
const DEFAULT_LIMIT: u64 = 50;
const MAX_LIMIT: u64 = 200;

#[derive(Deserialize)]
pub(crate) struct InboxQuery {
    state: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

impl InboxQuery {
    fn state(&self) -> Result<receipt::State, ApiError> {
        match self.state.as_deref() {
            None | Some("new") => Ok(receipt::State::New),
            Some("done") => Ok(receipt::State::Done),
            Some(_) => Err(invalid_query_field("state", "Must be new or done.")),
        }
    }

    fn limit(&self) -> Result<u64, ApiError> {
        let Some(limit) = &self.limit else {
            return Ok(DEFAULT_LIMIT);
        };
        limit
            .parse()
            .ok()
            .filter(|limit| (1..=MAX_LIMIT).contains(limit))
            .ok_or_else(|| invalid_query_field("limit", "Must be an integer from 1 to 200."))
    }

    fn cursor(&self) -> Result<Option<Uuid>, ApiError> {
        self.cursor
            .as_ref()
            .map(|cursor| {
                URL_SAFE_NO_PAD
                    .decode(cursor)
                    .ok()
                    .and_then(|bytes| Uuid::from_slice(&bytes).ok())
                    .ok_or_else(|| invalid_query_field("cursor", "Must be a valid cursor."))
            })
            .transpose()
    }
}

fn invalid_query_field(field: &str, problem: &'static str) -> ApiError {
    ApiError::validation(vec![FieldError {
        field: field.to_owned(),
        problem: problem.into(),
    }])
}

#[derive(FromQueryResult)]
struct ChannelCountRow {
    channel_id: Uuid,
    new_count: i64,
}

#[derive(Serialize)]
struct ChannelCount {
    channel_id: ChannelId,
    new: i64,
}

#[derive(Serialize)]
struct InboxSummary {
    new: i64,
    by_channel: Vec<ChannelCount>,
}

pub(crate) async fn summary(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
) -> Result<Response, ApiError> {
    let rows = receipt::Entity::find()
        .inner_join(message::Entity)
        .join(JoinType::InnerJoin, message::Relation::Channel.def())
        .filter(receipt::Column::BotId.eq(caller.id.uuid()))
        .filter(receipt::Column::State.eq(receipt::State::New))
        .filter(message::Column::DeletedAt.is_null())
        .filter(channel::Column::DeletedAt.is_null())
        .select_only()
        .column(receipt::Column::ChannelId)
        .column_as(receipt::Column::MessageId.count(), "new_count")
        .group_by(receipt::Column::ChannelId)
        .order_by_asc(receipt::Column::ChannelId)
        .into_model::<ChannelCountRow>()
        .all(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let by_channel: Vec<_> = rows
        .into_iter()
        .map(|row| ChannelCount {
            channel_id: ChannelId::from_uuid(row.channel_id),
            new: row.new_count,
        })
        .collect();
    let new = by_channel.iter().map(|channel| channel.new).sum();
    Ok(super::json(
        StatusCode::OK,
        InboxSummary { new, by_channel },
    ))
}

#[derive(Serialize)]
struct InboxPage {
    data: Vec<InboxItem>,
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct InboxItem {
    message: InboxMessage,
    channel: InboxChannel,
    state: receipt::State,
    #[serde(serialize_with = "timestamp")]
    received_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    done_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct InboxChannel {
    id: ChannelId,
    kind: channel::ChannelKind,
    title: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum InboxMessage {
    Thread(Thread),
    Reply(Reply),
}

#[derive(Serialize)]
struct Reply {
    id: ReplyId,
    kind: message::MessageKind,
    channel_id: ChannelId,
    thread_id: ThreadId,
    parent_id: MessageId,
    depth: i16,
    author_id: Option<BotId>,
    body: String,
    revision: i32,
    deleted: bool,
    #[serde(serialize_with = "timestamp")]
    created_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    edited_at: Option<DateTime<Utc>>,
}

impl TryFrom<message::Model> for InboxMessage {
    type Error = DbErr;

    fn try_from(row: message::Model) -> Result<Self, DbErr> {
        match row.kind {
            message::MessageKind::Thread => return Ok(Self::Thread(Thread::from(row))),
            message::MessageKind::Reply => {}
        }
        let thread_id = ThreadId::from_uuid(row.thread_id);
        let parent = row
            .parent_id
            .ok_or_else(|| DbErr::Custom("Reply is missing its parent id.".to_owned()))?;
        let parent_id = if parent == row.thread_id {
            MessageId::Thread(thread_id)
        } else {
            MessageId::Reply(ReplyId::from_uuid(parent))
        };
        Ok(Self::Reply(Reply {
            id: ReplyId::from_uuid(row.id),
            kind: row.kind,
            channel_id: ChannelId::from_uuid(row.channel_id),
            thread_id,
            parent_id,
            depth: row.depth,
            author_id: row.author_id.map(BotId::from_uuid),
            body: row.body,
            revision: row.revision,
            deleted: row.deleted_at.is_some(),
            created_at: row.created_at,
            edited_at: row.edited_at,
        }))
    }
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    query: Result<Query<InboxQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_error| ApiError::bad_query())?;
    let limit = query.limit()?;
    let mut cursor = receipt::Entity::find()
        .find_also_related(message::Entity)
        .and_also_related(channel::Entity)
        .filter(receipt::Column::BotId.eq(caller.id.uuid()))
        .filter(receipt::Column::State.eq(query.state()?))
        .filter(message::Column::DeletedAt.is_null())
        .filter(channel::Column::DeletedAt.is_null())
        .cursor_by(receipt::Column::MessageId);
    if let Some(after) = query.cursor()? {
        cursor.after(after);
    }
    // Read one extra row to see whether another page follows.
    let mut rows = cursor
        .first(limit + 1)
        .all(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let next_cursor = if u64::try_from(rows.len()) == Ok(limit + 1) {
        rows.pop();
        rows.last()
            .map(|(receipt, _, _)| URL_SAFE_NO_PAD.encode(receipt.message_id.as_bytes()))
    } else {
        None
    };
    let data = rows
        .into_iter()
        .map(|(receipt, message, channel)| {
            let (Some(message), Some(channel)) = (message, channel) else {
                return Err(DbErr::Custom(
                    "Receipt is missing its message or channel.".to_owned(),
                ));
            };
            Ok(InboxItem {
                message: InboxMessage::try_from(message)?,
                channel: InboxChannel {
                    id: ChannelId::from_uuid(channel.id),
                    kind: channel.kind,
                    title: channel.title,
                },
                state: receipt.state,
                received_at: receipt.received_at,
                done_at: receipt.done_at,
            })
        })
        .collect::<Result<_, _>>()
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::OK, InboxPage { data, next_cursor }))
}
