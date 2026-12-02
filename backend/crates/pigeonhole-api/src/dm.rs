use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::channel;
use sea_orm::sea_query::{Expr, LockType, OnConflict};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, DbErr, EntityTrait, IntoActiveModel, QueryFilter, QuerySelect,
};
use serde::Deserialize;
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::bot::Bot;
use crate::channel::read;
use crate::connection;
use crate::write::begin_write;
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
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let pair = connection::ordered_pair(caller.id, request.bot_id);
    connection::require(&transaction, &request_id, pair).await?;
    let (status, id) = open_channel(&transaction, pair)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let channel = read(&transaction, id, Some(caller.id))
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
    loop {
        let inserted = channel::Entity::insert(row.clone().into_active_model())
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

        // The insert found an existing direct channel for the pair.
        // Lock it until this transaction ends.
        // If the operator has already deleted it, no row is found and the loop inserts again.
        let existing = channel::Entity::find()
            .filter(channel::Column::Kind.eq(channel::ChannelKind::Direct))
            .filter(channel::Column::DeletedAt.is_null())
            .filter(channel::Column::DmBotLow.eq(low.uuid()))
            .filter(channel::Column::DmBotHigh.eq(high.uuid()))
            .lock(LockType::KeyShare)
            .one(transaction)
            .await?;
        if let Some(existing) = existing {
            return Ok((StatusCode::OK, ChannelId::from_uuid(existing.id)));
        }
    }
}
