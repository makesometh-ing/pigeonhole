//! Forum channel creation, channel access, and channel responses.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, channel_admin, message};
use sea_orm::sea_query::{Condition, Expr, ExprTrait, Query, SelectStatement};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait,
    IntoActiveModel, PaginatorTrait, QueryFilter, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::{ApiJson, ApiPath, present, text_error};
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
pub(crate) struct Channel {
    id: ChannelId,
    kind: channel::ChannelKind,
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

impl Channel {
    fn new(row: channel::Model, thread_count: u64, is_admin: bool) -> Self {
        let participant_ids = participants(&row);
        Self {
            id: ChannelId::from_uuid(row.id),
            kind: row.kind,
            title: row.title,
            description: row.description,
            audience: row.audience.map(|audience| audience.to_value()),
            participant_ids,
            thread_count,
            last_message_at: row.last_message_at,
            is_admin,
            following: true,
            created_at: row.created_at,
            updated_at: row.updated_at,
            deleted_at: row.deleted_at,
        }
    }
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
) -> Result<Response, ApiError> {
    require_access(&state.db, id, caller.id, &request_id).await?;
    let row = channel::Entity::find_by_id(id.uuid())
        .filter(channel::Column::DeletedAt.is_null())
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    let is_admin = channel_admin::Entity::find_by_id((id.uuid(), caller.id.uuid()))
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .is_some();
    let response = with_thread_count(&state.db, row, is_admin)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::OK, response))
}

pub(crate) async fn with_thread_count(
    db: &impl ConnectionTrait,
    row: channel::Model,
    is_admin: bool,
) -> Result<Channel, DbErr> {
    let threads = message::Entity::find()
        .filter(message::Column::ChannelId.eq(row.id))
        .filter(message::Column::Kind.eq(message::MessageKind::Thread))
        .filter(message::Column::DeletedAt.is_null())
        .count(db)
        .await?;
    Ok(Channel::new(row, threads, is_admin))
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(request): ApiJson<CreateChannel>,
) -> Result<Response, ApiError> {
    let admin_ids = request.validate(caller.id)?;
    let transaction = state
        .db
        .begin()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let registered = bot::Entity::find()
        .filter(bot::Column::Id.is_in(admin_ids.iter().map(BotId::uuid)))
        .count(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    if usize::try_from(registered) != Ok(admin_ids.len()) {
        return Err(ApiError::validation(vec![FieldError {
            field: "admin_ids".to_owned(),
            problem: "Each id must belong to a registered bot.".into(),
        }]));
    }

    let row = insert_channel(&transaction, request, &admin_ids)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(StatusCode::CREATED, Channel::new(row, 0, true)))
}

async fn insert_channel(
    transaction: &DatabaseTransaction,
    request: CreateChannel,
    admin_ids: &[BotId],
) -> Result<channel::Model, DbErr> {
    let id = ChannelId::from_uuid(Uuid::now_v7());
    let now = Utc::now();
    let row = channel::Model {
        id: id.uuid(),
        kind: channel::ChannelKind::Forum,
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

    let row = channel::Entity::insert(row.into_active_model())
        .exec_with_returning(transaction)
        .await?;
    channel_admin::Entity::insert_many(admin_ids.iter().map(|bot_id| {
        channel_admin::Model {
            channel_id: id.uuid(),
            bot_id: bot_id.uuid(),
            added_at: now,
        }
        .into_active_model()
    }))
    .exec_without_returning(transaction)
    .await?;
    Ok(row)
}

pub(crate) fn participants(row: &channel::Model) -> Option<[BotId; 2]> {
    Some([
        BotId::from_uuid(row.dm_bot_low?),
        BotId::from_uuid(row.dm_bot_high?),
    ])
}

pub(crate) async fn require_access(
    db: &impl ConnectionTrait,
    channel_id: ChannelId,
    caller: BotId,
    request_id: &RequestId,
) -> Result<(), ApiError> {
    let access = bots_with_access(channel_id)
        .expr(Expr::val(1))
        .and_where(bot::Column::Id.eq(caller.uuid()))
        .to_owned();
    db.query_one(&access)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    Ok(())
}

/// Builds a query over the bots that have access to the channel.
pub(crate) fn bots_with_access(id: ChannelId) -> SelectStatement {
    let bot_id = (bot::Entity, bot::Column::Id);
    let channel_id = (channel::Entity, channel::Column::Id);
    let channel_admin = Query::select()
        .expr(Expr::val(1))
        .from(channel_admin::Entity)
        .and_where(
            Expr::col((channel_admin::Entity, channel_admin::Column::ChannelId)).equals(channel_id),
        )
        .and_where(Expr::col((channel_admin::Entity, channel_admin::Column::BotId)).equals(bot_id))
        .to_owned();

    Query::select()
        .from(bot::Entity)
        .from(channel::Entity)
        .and_where(channel::Column::Id.eq(id.uuid()))
        .and_where(channel::Column::DeletedAt.is_null())
        .cond_where(
            Condition::any()
                .add(channel::Column::Audience.eq(channel::Audience::Everyone))
                .add(Expr::col(bot_id).equals((channel::Entity, channel::Column::DmBotLow)))
                .add(Expr::col(bot_id).equals((channel::Entity, channel::Column::DmBotHigh)))
                .add(Expr::exists(channel_admin)),
        )
        .to_owned()
}

impl CreateChannel {
    fn validate(&self, caller: BotId) -> Result<Vec<BotId>, ApiError> {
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
                problem: "Only audience everyone is accepted.".into(),
            }),
        }
        let mut admin_ids: Vec<_> = self
            .admin_ids
            .iter()
            .copied()
            .filter(|id| *id != caller)
            .collect();
        admin_ids.sort_unstable();
        if self.admin_ids.len() > 256 {
            errors.push(FieldError {
                field: "admin_ids".to_owned(),
                problem: "At most 256 bot ids can be provided.".into(),
            });
        } else if admin_ids.windows(2).any(|pair| pair[0] == pair[1]) {
            errors.push(FieldError {
                field: "admin_ids".to_owned(),
                problem: "Ids of other bots must be unique.".into(),
            });
        }
        if errors.is_empty() {
            admin_ids.push(caller);
            Ok(admin_ids)
        } else {
            Err(ApiError::validation(errors))
        }
    }
}
