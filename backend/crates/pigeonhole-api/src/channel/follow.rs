//! Follow and unfollow requests for forum channels.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{channel, channel_unfollow};
use sea_orm::sea_query::{Expr, ExprTrait, LockType, OnConflict, Query, SimpleExpr};
use sea_orm::{DatabaseTransaction, EntityTrait, Set};
use tower_http::request_id::RequestId;

use super::manage::require_forum;
use super::{channel_inbox_items_for_bot, lock_with_access};
use crate::AppState;
use crate::body::ApiPath;
use crate::bot::Bot;
use crate::error::ApiError;
use crate::write::begin_write;

pub(crate) async fn follow(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
) -> Result<StatusCode, ApiError> {
    let transaction = lock_for_follow_change(&state, id, caller.id, &request_id).await?;
    channel_unfollow::Entity::delete_by_id((id.uuid(), caller.id.uuid()))
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn unfollow(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
) -> Result<StatusCode, ApiError> {
    let transaction = lock_for_follow_change(&state, id, caller.id, &request_id).await?;
    channel_unfollow::Entity::insert(channel_unfollow::ActiveModel {
        channel_id: Set(id.uuid()),
        bot_id: Set(caller.id.uuid()),
        unfollowed_at: Set(Utc::now()),
    })
    .on_conflict(
        OnConflict::columns([
            channel_unfollow::Column::ChannelId,
            channel_unfollow::Column::BotId,
        ])
        .do_nothing()
        .to_owned(),
    )
    .exec_without_returning(&transaction)
    .await
    .map_err(|error| ApiError::internal(&request_id, error))?;
    channel_inbox_items_for_bot(id, caller.id)
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn following(bot_id: SimpleExpr) -> SimpleExpr {
    Expr::not_exists(
        Query::select()
            .expr(Expr::val(1))
            .from(channel_unfollow::Entity)
            .and_where(
                Expr::col((
                    channel_unfollow::Entity,
                    channel_unfollow::Column::ChannelId,
                ))
                .equals((channel::Entity, channel::Column::Id)),
            )
            .and_where(
                Expr::col((channel_unfollow::Entity, channel_unfollow::Column::BotId)).eq(bot_id),
            )
            .to_owned(),
    )
}

async fn lock_for_follow_change(
    state: &AppState,
    id: ChannelId,
    caller: BotId,
    request_id: &RequestId,
) -> Result<DatabaseTransaction, ApiError> {
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    // The server waits for the channel lock to post, edit, delete, or mark a message.
    // It also waits for the lock to edit or delete the channel, change its audience,
    // or add or remove a channel admin.
    let channel = lock_with_access(&transaction, id, caller, LockType::Update, request_id).await?;
    require_forum(channel.kind)?;
    Ok(transaction)
}
