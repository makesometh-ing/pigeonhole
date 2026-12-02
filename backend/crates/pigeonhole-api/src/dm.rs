//! Opening the direct channel between two connected bots.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::channel;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, IntoActiveModel, QueryFilter,
    TransactionTrait,
};
use serde::Deserialize;
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::bot::Bot;
use crate::channel::get_for_caller;
use crate::connection;
use crate::{body::ApiJson, error::ApiError};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OpenDm {
    bot_id: BotId,
}

pub(crate) async fn open(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(request): ApiJson<OpenDm>,
) -> Result<Response, ApiError> {
    let transaction = state
        .db
        .begin()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let pair = connection::ordered_pair(caller.id, request.bot_id);
    connection::require(&transaction, &request_id, pair).await?;
    let (status, id) = open_channel(&transaction, pair)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let channel = get_for_caller(&transaction, id, caller.id)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(super::json(status, channel))
}

async fn open_channel(
    transaction: &DatabaseTransaction,
    [low, high]: [BotId; 2],
) -> Result<(StatusCode, ChannelId), DbErr> {
    let id = ChannelId::from_uuid(Uuid::now_v7());
    let now = Utc::now();
    let row = channel::Model {
        id: id.uuid(),
        kind: channel::ChannelKind::Direct,
        title: None,
        description: None,
        audience: None,
        dm_bot_low: Some(low.uuid()),
        dm_bot_high: Some(high.uuid()),
        last_message_at: None,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    let inserted = channel::Entity::insert(row.into_active_model())
        .on_conflict(
            OnConflict::columns([channel::Column::DmBotLow, channel::Column::DmBotHigh])
                .target_and_where(Expr::cust("kind = 'direct' AND deleted_at IS NULL"))
                .do_nothing()
                .to_owned(),
        )
        .exec_without_returning(transaction)
        .await?;
    if inserted == 1 {
        return Ok((StatusCode::CREATED, id));
    }

    // Read the channel in a new statement after the concurrent insert commits.
    let existing = channel::Entity::find()
        .filter(channel::Column::Kind.eq(channel::ChannelKind::Direct))
        .filter(channel::Column::DeletedAt.is_null())
        .filter(channel::Column::DmBotLow.eq(low.uuid()))
        .filter(channel::Column::DmBotHigh.eq(high.uuid()))
        .one(transaction)
        .await?
        .ok_or_else(|| DbErr::RecordNotFound("Direct channel not found after insert.".into()))?;
    Ok((StatusCode::OK, ChannelId::from_uuid(existing.id)))
}
