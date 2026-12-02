pub(crate) mod audience;
pub(crate) mod follow;
pub(crate) mod manage;

use std::collections::HashSet;

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, channel_admin, channel_audience, inbox_item, message};
use sea_orm::sea_query::{
    Condition, Expr, ExprTrait, LockType, Query, SelectStatement, SimpleExpr,
};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, DeleteMany, EntityTrait,
    FromQueryResult, IntoActiveModel, QueryFilter, QuerySelect, Select,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::body::{ApiJson, ApiPath, ApiQuery, present, text_error};
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::error::{ApiError, FieldError};
use crate::page::PageQuery;
use crate::write::begin_write;

use self::audience::{AudienceSetting, insert_entries};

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

#[derive(Serialize)]
pub(crate) struct Channel {
    id: ChannelId,
    kind: channel::ChannelKind,
    title: Option<String>,
    description: Option<String>,
    audience: Option<String>,
    participant_ids: Option<[BotId; 2]>,
    thread_count: i64,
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

impl From<ChannelRow> for Channel {
    fn from(response: ChannelRow) -> Self {
        let row = response.channel;
        let participant_ids = participants(&row);
        Self {
            id: ChannelId::from_uuid(row.id),
            kind: row.kind,
            title: row.title,
            description: row.description,
            audience: row.audience.map(|audience| audience.to_value()),
            participant_ids,
            thread_count: response.thread_count,
            last_message_at: row.last_message_at,
            is_admin: response.is_admin,
            following: response.following,
            created_at: row.created_at,
            updated_at: row.updated_at,
            deleted_at: row.deleted_at,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct ChannelQuery {
    kind: Option<String>,
    #[serde(flatten)]
    page: PageQuery,
}

#[derive(FromQueryResult)]
struct ChannelRow {
    #[sea_orm(nested)]
    channel: channel::Model,
    thread_count: i64,
    is_admin: bool,
    following: bool,
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiQuery(query): ApiQuery<ChannelQuery>,
) -> Result<Response, ApiError> {
    let page_request = query.page.parse()?;
    let kind = match query.kind.as_deref() {
        None => None,
        Some("forum") => Some(channel::ChannelKind::Forum),
        Some("direct") => Some(channel::ChannelKind::Direct),
        Some(_) => return Err(ApiError::invalid_field("kind", "Must be forum or direct.")),
    };
    let mut channels = channel_responses(caller.id);
    if let Some(kind) = kind {
        channels = channels.filter(channel::Column::Kind.eq(kind));
    }
    let mut cursor = channels
        .cursor_by(channel::Column::Id)
        .into_model::<ChannelRow>();
    let page = page_request
        .fetch(cursor.desc(), &state.db, &request_id, |row| row.channel.id)
        .await?;
    Ok(super::json(StatusCode::OK, page.map(Channel::from)))
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
) -> Result<Response, ApiError> {
    let response = get_for_caller(&state.db, id, caller.id)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    Ok(super::json(StatusCode::OK, response))
}

pub(crate) async fn get_for_caller(
    db: &impl ConnectionTrait,
    id: ChannelId,
    caller: BotId,
) -> Result<Option<Channel>, DbErr> {
    channel_responses(caller)
        .filter(channel::Column::Id.eq(id.uuid()))
        .into_model::<ChannelRow>()
        .one(db)
        .await
        .map(|row| row.map(Channel::from))
}

fn channel_responses(caller: BotId) -> Select<channel::Entity> {
    let threads = Query::select()
        .expr(message::Column::Id.count())
        .from(message::Entity)
        .and_where(
            Expr::col((message::Entity, message::Column::ChannelId))
                .equals((channel::Entity, channel::Column::Id)),
        )
        .and_where(message::Column::Kind.eq(message::MessageKind::Thread))
        .and_where(message::Column::DeletedAt.is_null())
        .to_owned();
    accessible_channels(caller)
        .expr_as(Expr::from(threads), "thread_count")
        .expr_as(
            Expr::exists(channel_admins(Expr::val(caller.uuid()))),
            "is_admin",
        )
        .expr_as(follow::following(Expr::val(caller.uuid())), "following")
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(request): ApiJson<CreateChannel>,
) -> Result<Response, ApiError> {
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let (admin_ids, audience_ids) = request
        .validate(&transaction, caller.id, &request_id)
        .await?;

    let row = insert_channel(&transaction, request, &admin_ids, &audience_ids)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let response = Channel::from(ChannelRow {
        channel: row,
        thread_count: 0,
        is_admin: true,
        following: true,
    });
    Ok(super::json(StatusCode::CREATED, response))
}

async fn insert_channel(
    transaction: &DatabaseTransaction,
    request: CreateChannel,
    admin_ids: &[BotId],
    audience_ids: &[BotId],
) -> Result<channel::Model, DbErr> {
    let id = ChannelId::from_uuid(Uuid::now_v7());
    let now = Utc::now();
    let row = channel::Model {
        id: id.uuid(),
        kind: channel::ChannelKind::Forum,
        title: Some(request.title),
        description: request.description,
        audience: Some(request.audience.kind()),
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
    insert_entries(transaction, id, audience_ids, now).await?;
    Ok(row)
}

async fn registration_errors(
    transaction: &DatabaseTransaction,
    ids: &[BotId],
    field: &str,
    request_id: &RequestId,
) -> Result<Vec<FieldError>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let registered = bot::Entity::find()
        .filter(bot::Column::Id.is_in(ids.iter().map(BotId::uuid)))
        .select_only()
        .column(bot::Column::Id)
        .into_tuple::<Uuid>()
        .all(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    let registered: HashSet<_> = registered.into_iter().collect();
    Ok(ids
        .iter()
        .enumerate()
        .filter(|(_, id)| !registered.contains(&id.uuid()))
        .map(|(index, _)| FieldError {
            field: format!("{field}[{index}]"),
            problem: "Must belong to a registered bot.".into(),
        })
        .collect())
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
) -> Result<channel::Model, ApiError> {
    accessible_channels(caller)
        .filter(channel::Column::Id.eq(channel_id.uuid()))
        .one(db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::channel_not_found)
}

/// Checks access after locking the channel.
///
/// Another request may change the audience or channel admins while the caller waits.
pub(crate) async fn lock_with_access(
    transaction: &DatabaseTransaction,
    id: ChannelId,
    caller: BotId,
    lock: LockType,
    request_id: &RequestId,
) -> Result<channel::Model, ApiError> {
    let row = lock_live(transaction, id, lock, request_id).await?;
    require_access(transaction, id, caller, request_id).await?;
    Ok(row)
}

pub(crate) async fn lock_live(
    transaction: &DatabaseTransaction,
    id: ChannelId,
    lock: LockType,
    request_id: &RequestId,
) -> Result<channel::Model, ApiError> {
    channel::Entity::find_by_id(id.uuid())
        .filter(channel::Column::DeletedAt.is_null())
        .lock(lock)
        .one(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::channel_not_found)
}

pub(crate) async fn lock_for_message_write(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    caller: BotId,
    request_id: &RequestId,
) -> Result<channel::Model, ApiError> {
    lock_with_access(
        transaction,
        channel_id,
        caller,
        LockType::NoKeyUpdate,
        request_id,
    )
    .await
}

pub(crate) fn accessible_channels(caller: BotId) -> Select<channel::Entity> {
    channel::Entity::find().filter(access_condition(Expr::val(caller.uuid())))
}

pub(crate) fn bots_with_access(id: ChannelId) -> SelectStatement {
    Query::select()
        .from(bot::Entity)
        .from(channel::Entity)
        .and_where(channel::Column::Id.eq(id.uuid()))
        .cond_where(access_condition(Expr::col((bot::Entity, bot::Column::Id))))
        .to_owned()
}

async fn remove_inaccessible_inbox_items(
    transaction: &DatabaseTransaction,
    id: ChannelId,
) -> Result<(), DbErr> {
    channel_inbox_items(id)
        .filter(bot_without_access(bots_with_access(id)))
        .exec(transaction)
        .await?;
    Ok(())
}

async fn remove_inaccessible_inbox_items_for_bot(
    transaction: &DatabaseTransaction,
    id: ChannelId,
    bot_id: BotId,
) -> Result<(), DbErr> {
    let mut bots = bots_with_access(id);
    bots.and_where(bot::Column::Id.eq(bot_id.uuid()));
    channel_inbox_items_for_bot(id, bot_id)
        .filter(bot_without_access(bots))
        .exec(transaction)
        .await?;
    Ok(())
}

fn channel_inbox_items(id: ChannelId) -> DeleteMany<inbox_item::Entity> {
    inbox_item::Entity::delete_many().filter(inbox_item::Column::ChannelId.eq(id.uuid()))
}

fn channel_inbox_items_for_bot(id: ChannelId, bot_id: BotId) -> DeleteMany<inbox_item::Entity> {
    channel_inbox_items(id).filter(inbox_item::Column::BotId.eq(bot_id.uuid()))
}

fn bot_without_access(mut bots_with_access: SelectStatement) -> SimpleExpr {
    bots_with_access.column((bot::Entity, bot::Column::Id));
    inbox_item::Column::BotId.not_in_subquery(bots_with_access)
}

fn access_condition(bot_id: SimpleExpr) -> Condition {
    Condition::all()
        .add(channel::Column::DeletedAt.is_null())
        .add(
            Condition::any()
                .add(
                    bot_id
                        .clone()
                        .eq(Expr::col((channel::Entity, channel::Column::DmBotLow))),
                )
                .add(
                    bot_id
                        .clone()
                        .eq(Expr::col((channel::Entity, channel::Column::DmBotHigh))),
                )
                .add(channel::Column::Audience.eq(channel::Audience::Everyone))
                .add(Expr::exists(audience_bots(bot_id.clone())))
                .add(Expr::exists(channel_admins(bot_id))),
        )
}

fn audience_bots(bot_id: SimpleExpr) -> SelectStatement {
    Query::select()
        .expr(Expr::val(1))
        .from(channel_audience::Entity)
        .and_where(
            Expr::col((
                channel_audience::Entity,
                channel_audience::Column::ChannelId,
            ))
            .equals((channel::Entity, channel::Column::Id)),
        )
        .and_where(
            Expr::col((channel_audience::Entity, channel_audience::Column::BotId)).eq(bot_id),
        )
        .to_owned()
}

fn channel_admins(bot_id: SimpleExpr) -> SelectStatement {
    Query::select()
        .expr(Expr::val(1))
        .from(channel_admin::Entity)
        .and_where(
            Expr::col((channel_admin::Entity, channel_admin::Column::ChannelId))
                .equals((channel::Entity, channel::Column::Id)),
        )
        .and_where(Expr::col((channel_admin::Entity, channel_admin::Column::BotId)).eq(bot_id))
        .to_owned()
}

impl CreateChannel {
    async fn validate(
        &self,
        transaction: &DatabaseTransaction,
        caller: BotId,
        request_id: &RequestId,
    ) -> Result<(Vec<BotId>, Vec<BotId>), ApiError> {
        let mut errors: Vec<_> = [
            text_error("title", &self.title, 1, 200),
            self.description
                .as_deref()
                .and_then(|value| text_error("description", value, 0, 4000)),
        ]
        .into_iter()
        .flatten()
        .collect();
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
        } else {
            errors.extend(
                registration_errors(transaction, &self.admin_ids, "admin_ids", request_id).await?,
            );
        }
        let audience_ids = match self.audience.ids("audience.bot_ids") {
            Ok(ids) => {
                errors.extend(
                    registration_errors(transaction, &ids, "audience.bot_ids", request_id).await?,
                );
                ids
            }
            Err(error) => {
                errors.push(error);
                Vec::new()
            }
        };
        if errors.is_empty() {
            admin_ids.push(caller);
            Ok((admin_ids, audience_ids))
        } else {
            Err(ApiError::validation(errors))
        }
    }
}
