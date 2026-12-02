use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, channel_unfollow};
use sea_orm::sea_query::{Expr, ExprTrait, LockType, OnConflict, Query, SimpleExpr};
use sea_orm::{ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, Set};
use tower_http::request_id::RequestId;

use super::manage::require_forum;
use super::{channel_inbox_items_for_bot, lock_with_access, require_visible};
use crate::AppState;
use crate::body::{ApiPath, ApiQuery};
use crate::bot::Bot;
use crate::error::ApiError;
use crate::page::PageQuery;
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

pub(crate) async fn list_unfollows(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> Result<Response, ApiError> {
    let page = query.parse()?;
    let channel = require_visible(&state.db, id, None, false, &request_id).await?;
    require_forum(channel.kind)?;
    let mut cursor = channel_unfollow::Entity::find()
        .filter(channel_unfollow::Column::ChannelId.eq(id.uuid()))
        .find_also_related(bot::Entity)
        .cursor_by((
            channel_unfollow::Column::UnfollowedAt,
            channel_unfollow::Column::BotId,
        ));
    let rows = page
        .fetch(&mut cursor, &state.db, &request_id, |(entry, _)| {
            (entry.unfollowed_at, entry.bot_id)
        })
        .await?;
    Ok(crate::json(
        StatusCode::OK,
        rows.map(|(_, bot)| Bot::from(bot.expect("An unfollow entry belongs to a registered bot"))),
    ))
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
    // Marks in progress hold FOR KEY SHARE on the channel.
    // FOR UPDATE waits for those marks to finish.
    // The server then removes the inbox items for the unfollow.
    let channel = lock_with_access(&transaction, id, caller, LockType::Update, request_id).await?;
    require_forum(channel.kind)?;
    Ok(transaction)
}
