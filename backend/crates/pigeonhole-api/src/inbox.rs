pub(super) mod mark;

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{channel, inbox_item, message};
use sea_orm::{
    ColumnTrait, DbErr, EntityTrait, FromQueryResult, JoinType, QueryFilter, QueryOrder,
    QuerySelect, RelationTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::{ApiPath, ApiQuery};
use crate::bot::{Bot, optional_timestamp, require_registered, timestamp};
use crate::error::ApiError;
use crate::page::{PageQuery, PageRequest};
use crate::reply::Reply;
use crate::thread::Thread;

#[derive(Deserialize)]
pub(crate) struct InboxQuery {
    state: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

impl InboxQuery {
    fn state(&self) -> Result<inbox_item::State, ApiError> {
        match self.state.as_deref() {
            None | Some("new") => Ok(inbox_item::State::New),
            Some("done") => Ok(inbox_item::State::Done),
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
    summary_for(&state, caller.id, &request_id).await
}

pub(crate) async fn admin_summary(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
) -> Result<Response, ApiError> {
    require_registered(&state.db, bot_id, &request_id).await?;
    summary_for(&state, bot_id, &request_id).await
}

async fn summary_for(
    state: &AppState,
    bot_id: BotId,
    request_id: &RequestId,
) -> Result<Response, ApiError> {
    let rows = inbox_item::Entity::find()
        .inner_join(message::Entity)
        .join(JoinType::InnerJoin, message::Relation::Channel.def())
        .filter(inbox_item::Column::BotId.eq(bot_id.uuid()))
        .filter(inbox_item::Column::State.eq(inbox_item::State::New))
        .filter(message::Column::DeletedAt.is_null())
        .filter(channel::Column::DeletedAt.is_null())
        .select_only()
        .column(inbox_item::Column::ChannelId)
        .column_as(inbox_item::Column::MessageId.count(), "new_count")
        .group_by(inbox_item::Column::ChannelId)
        .order_by_asc(inbox_item::Column::ChannelId)
        .into_model::<ChannelCountRow>()
        .all(&state.db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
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
    state: inbox_item::State,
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
    let page = query.page.parse()?;
    list_for(&state, caller.id, query.state()?, &page, &request_id).await
}

pub(crate) async fn admin_list(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
    ApiQuery(query): ApiQuery<InboxQuery>,
) -> Result<Response, ApiError> {
    let page = query.page.parse()?;
    let item_state = query.state()?;
    require_registered(&state.db, bot_id, &request_id).await?;
    list_for(&state, bot_id, item_state, &page, &request_id).await
}

async fn list_for(
    state: &AppState,
    bot_id: BotId,
    item_state: inbox_item::State,
    page_request: &PageRequest,
    request_id: &RequestId,
) -> Result<Response, ApiError> {
    let mut cursor = inbox_item::Entity::find()
        .find_also_related(message::Entity)
        .and_also_related(channel::Entity)
        .filter(inbox_item::Column::BotId.eq(bot_id.uuid()))
        .filter(inbox_item::Column::State.eq(item_state))
        .filter(message::Column::DeletedAt.is_null())
        .filter(channel::Column::DeletedAt.is_null())
        .cursor_by(inbox_item::Column::MessageId);
    let page = page_request
        .fetch(&mut cursor, &state.db, request_id, |(inbox_item, _, _)| {
            inbox_item.message_id
        })
        .await?;
    let page = page
        .try_map(|(inbox_item, message, channel)| {
            let (Some(message), Some(channel)) = (message, channel) else {
                return Err(DbErr::Custom(
                    "Inbox item is missing its message or channel.".to_owned(),
                ));
            };
            Ok(InboxItem {
                message: InboxMessage::try_from(message)?,
                channel: InboxChannel {
                    id: ChannelId::from_uuid(channel.id),
                    kind: channel.kind,
                    title: channel.title,
                },
                state: inbox_item.state,
                received_at: inbox_item.received_at,
                done_at: inbox_item.done_at,
            })
        })
        .map_err(|error| ApiError::internal(request_id, error))?;
    Ok(super::json(StatusCode::OK, page))
}
