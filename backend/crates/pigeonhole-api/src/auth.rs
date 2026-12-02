//! Bearer authentication for the admin API, REST API, and MCP server.

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_entity::{api_key, bot};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sha2::{Digest, Sha256};
use tower_http::request_id::RequestId;

use crate::AppState;
use crate::bot::Bot;
use crate::error::ApiError;

// See spec section 3.
pub(crate) const API_KEY_PREFIX: &str = "phk_";
const API_KEY_SUFFIX_LENGTH: usize = 43;

pub(crate) async fn operator(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let token = bearer(request.headers())?;
    if !state.operator.accepts(token, Utc::now()) {
        return Err(ApiError::unauthorized());
    }
    Ok(next.run(request).await)
}

pub(crate) async fn bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let key = bearer(request.headers())?;
    if !key.strip_prefix(API_KEY_PREFIX).is_some_and(|suffix| {
        suffix.len() == API_KEY_SUFFIX_LENGTH
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }) {
        return Err(ApiError::unauthorized());
    }

    let caller = bot::Entity::find()
        .inner_join(api_key::Entity)
        .filter(api_key::Column::KeyHash.eq(key_hash(key)))
        .filter(api_key::Column::RevokedAt.is_null())
        .filter(bot::Column::DisabledAt.is_null())
        .one(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::unauthorized)?;
    request.extensions_mut().insert(Bot::from(caller));
    Ok(next.run(request).await)
}

pub(crate) fn key_hash(key: &str) -> Vec<u8> {
    Sha256::digest(key).to_vec()
}

fn bearer(headers: &HeaderMap) -> Result<&str, ApiError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().and_then(|value| value.to_str().ok());
    if values.next().is_some() {
        return Err(ApiError::unauthorized());
    }

    value
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
        .map(|(_, credential)| credential.trim_start_matches(' '))
        .filter(|credential| !credential.is_empty())
        .ok_or_else(ApiError::unauthorized)
}
