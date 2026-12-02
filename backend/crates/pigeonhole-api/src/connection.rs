use axum::Extension;
use axum::extract::{Query, State, rejection::QueryRejection};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::BotId;
use pigeonhole_entity::{bot, connection};
use sea_orm::sea_query::{
    Expr, ExprTrait, OnConflict, Query as SqlQuery, SelectStatement, UnionType,
};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QuerySelect, Select, Set, SqlErr,
};
use tower_http::request_id::RequestId;

use crate::AppState;
use crate::auth::Access;
use crate::body::ApiPath;
use crate::bot::{Bot, list_response, require_registered};
use crate::error::{ApiError, FieldError};
use crate::page::PageQuery;
use crate::write::begin_write;

pub(crate) async fn list(
    State(state): State<AppState>,
    Extension(caller): Extension<Bot>,
    Extension(request_id): Extension<RequestId>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_error| ApiError::bad_query())?;
    let page = query.parse()?;
    list_response(connected_bots(caller.id), &page, &state.db, &request_id).await
}

pub(crate) async fn list_for_bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_error| ApiError::bad_query())?;
    let page = query.parse()?;
    require_registered(&state.db, bot_id, &request_id).await?;
    list_response(connected_bots(bot_id), &page, &state.db, &request_id).await
}

fn connected_bots(bot_id: BotId) -> Select<bot::Entity> {
    bot::Entity::find().filter(bot::Column::Id.in_subquery(peer_ids(Expr::val(bot_id.uuid()))))
}

pub(crate) fn peer_ids(bot_id: Expr) -> SelectStatement {
    SqlQuery::select()
        .column(connection::Column::BotHigh)
        .from(connection::Entity)
        .and_where(Expr::col(connection::Column::BotLow).eq(bot_id.clone()))
        .union(
            UnionType::All,
            SqlQuery::select()
                .column(connection::Column::BotLow)
                .from(connection::Entity)
                .and_where(Expr::col(connection::Column::BotHigh).eq(bot_id))
                .take(),
        )
        .take()
}

pub(crate) async fn add(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath((bot_id, other_bot_id)): ApiPath<(BotId, BotId)>,
) -> Result<StatusCode, ApiError> {
    if bot_id == other_bot_id {
        return Err(ApiError::validation(vec![FieldError {
            field: "other_bot_id".to_owned(),
            problem: "The two bot ids must be different.".into(),
        }]));
    }

    let [low, high] = ordered_pair(bot_id, other_bot_id);
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let result = connection::Entity::insert(connection::ActiveModel {
        bot_low: Set(low.uuid()),
        bot_high: Set(high.uuid()),
        created_at: Set(Utc::now()),
    })
    .on_conflict(
        OnConflict::columns([connection::Column::BotLow, connection::Column::BotHigh])
            .do_nothing()
            .to_owned(),
    )
    .exec_without_returning(&transaction)
    .await;
    match result {
        Ok(_) => {
            transaction
                .commit()
                .await
                .map_err(|error| ApiError::internal(&request_id, error))?;
            access.audit(&state, &[&bot_id, &other_bot_id]);
            Ok(StatusCode::NO_CONTENT)
        }
        Err(error)
            if matches!(
                error.sql_err(),
                Some(SqlErr::ForeignKeyConstraintViolation(_))
            ) =>
        {
            Err(ApiError::bot_not_found())
        }
        Err(error) => Err(ApiError::internal(&request_id, error)),
    }
}

pub(crate) async fn remove(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath((bot_id, other_bot_id)): ApiPath<(BotId, BotId)>,
) -> Result<StatusCode, ApiError> {
    let [low, high] = ordered_pair(bot_id, other_bot_id);
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    connection::Entity::delete_by_id((low.uuid(), high.uuid()))
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&bot_id, &other_bot_id]);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn require(
    transaction: &DatabaseTransaction,
    request_id: &RequestId,
    [low, high]: [BotId; 2],
) -> Result<(), ApiError> {
    connection::Entity::find_by_id((low.uuid(), high.uuid()))
        .lock_shared()
        .one(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::not_connected)?;
    Ok(())
}

pub(crate) fn ordered_pair(first: BotId, second: BotId) -> [BotId; 2] {
    let mut pair = [first, second];
    pair.sort_unstable_by_key(BotId::uuid);
    pair
}
