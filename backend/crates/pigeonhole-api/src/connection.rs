//! Adding connections and checking them inside direct channel transactions.

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::Utc;
use pigeonhole_domain::BotId;
use pigeonhole_entity::connection;
use sea_orm::sea_query::OnConflict;
use sea_orm::{DatabaseTransaction, EntityTrait, QuerySelect, Set, SqlErr};
use tower_http::request_id::RequestId;

use crate::AppState;
use crate::body::ApiPath;
use crate::error::{ApiError, FieldError};

pub(crate) async fn add(
    State(state): State<AppState>,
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
    .exec_without_returning(&state.db)
    .await;
    match result {
        Ok(_) => Ok(StatusCode::NO_CONTENT),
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
