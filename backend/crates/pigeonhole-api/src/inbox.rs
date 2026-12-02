//! Inbox summaries and pages for the caller.

pub(super) mod mark;

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::ChannelId;
use pigeonhole_entity::{channel, message, receipt};
use sea_orm::{
    ColumnTrait, DbErr, EntityTrait, FromQueryResult, JoinType, QueryFilter, QueryOrder,
    QuerySelect, RelationTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::ApiQuery;
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::error::ApiError;
use crate::page::{Page, PageQuery};
use crate::reply::Reply;
use crate::thread::Thread;

#[derive(Deserialize)]
pub(crate) struct InboxQuery {
    state: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

impl InboxQuery {
    fn state(&self) -> Result<receipt::State, ApiError> {
        match self.state.as_deref() {
            None | Some("new") => Ok(receipt::State::New),
            Some("done") => Ok(receipt::State::Done),
            Some(_) => Err(ApiError::invalid_field("state", "Must be new or done.")),
        }
    }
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

impl TryFrom<message::Model> for InboxMessage {
    type Error = DbErr;

    fn try_from(row: message::Model) -> Result<Self, DbErr> {
        match row.kind {
            message::MessageKind::Thread => Ok(Self::Thread(Thread::from(row))),
            message::MessageKind::Reply => Ok(Self::Reply(Reply::try_from(row)?)),
        }
    }
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiQuery(query): ApiQuery<InboxQuery>,
) -> Result<Response, ApiError> {
    let mut cursor = receipt::Entity::find()
        .find_also_related(message::Entity)
        .and_also_related(channel::Entity)
        .filter(receipt::Column::BotId.eq(caller.id.uuid()))
        .filter(receipt::Column::State.eq(query.state()?))
        .filter(message::Column::DeletedAt.is_null())
        .filter(channel::Column::DeletedAt.is_null())
        .cursor_by(receipt::Column::MessageId);
    let Page { data, next_cursor } = query
        .page
        .fetch(&mut cursor, &state.db, &request_id, |(receipt, _, _)| {
            receipt.message_id
        })
        .await?;
    let data = data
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
    Ok(super::json(
        StatusCode::OK,
        Page::<InboxItem> { data, next_cursor },
    ))
}
