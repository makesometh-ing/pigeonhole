use std::fmt::Display;
use std::net::IpAddr;

use axum::Extension;
use axum::extract::{MatchedPath, Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::Response;
use chrono::Utc;
use pigeonhole_domain::BotId;
use pigeonhole_entity::{api_key, bot};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use sha2::{Digest, Sha256};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::bot::Bot;
use crate::error::ApiError;

pub(crate) const API_KEY_PREFIX: &str = "phk_";
// Length of the unpadded base64url encoding of 32 random bytes.
const API_KEY_SUFFIX_LENGTH: usize = 43;

#[derive(Clone)]
pub(crate) enum Access {
    Bot(BotId),
    Operator { method: Method, route: MatchedPath },
}

impl Access {
    pub(crate) fn bot_id(&self) -> Option<BotId> {
        match self {
            Self::Bot(id) => Some(*id),
            Self::Operator { .. } => None,
        }
    }

    pub(crate) fn audit(&self, state: &AppState, ids: &[&dyn Display]) {
        if let Self::Operator { method, route } = self {
            crate::audit::write(&state.operator, route.as_str(), (method, ids), None);
        }
    }

    pub(crate) fn include_deleted(&self, value: Option<&str>) -> Result<bool, ApiError> {
        match (self, value) {
            (Self::Bot(_), _) | (_, None | Some("false")) => Ok(false),
            (_, Some("true")) => Ok(true),
            (_, Some(_)) => Err(ApiError::invalid_field(
                "include_deleted",
                "Must be true or false.",
            )),
        }
    }
}

pub(crate) async fn operator(
    State(state): State<AppState>,
    Extension(ip): Extension<IpAddr>,
    route: MatchedPath,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if !bearer(request.headers()).is_some_and(|token| state.operator.accepts(token, Utc::now())) {
        state.limits.check_ip(ip)?;
        return Err(ApiError::unauthorized());
    }
    let method = request.method().clone();
    request
        .extensions_mut()
        .insert(Access::Operator { method, route });
    Ok(next.run(request).await)
}

pub(crate) async fn login(
    State(state): State<AppState>,
    Extension(ip): Extension<IpAddr>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    state.limits.check_ip(ip)?;
    Ok(next.run(request).await)
}

pub(crate) async fn rest_bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Extension(ip): Extension<IpAddr>,
    mut request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let (caller, key_id) = require_bot(request.headers(), ip, &request_id, &state).await?;
    state.limits.check_key(key_id)?;
    request.extensions_mut().insert(Access::Bot(caller.id));
    request.extensions_mut().insert(caller);
    Ok(next.run(request).await)
}

pub(crate) async fn mcp_bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    Extension(ip): Extension<IpAddr>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    require_bot(request.headers(), ip, &request_id, &state).await?;
    Ok(next.run(request).await)
}

async fn require_bot(
    headers: &HeaderMap,
    ip: IpAddr,
    request_id: &RequestId,
    state: &AppState,
) -> Result<(Bot, Uuid), ApiError> {
    if let Some(key) = bearer(headers).filter(|key| valid_key_format(key)) {
        let caller = bot::Entity::find()
            .find_also_related(api_key::Entity)
            .filter(api_key::Column::KeyHash.eq(key_hash(key)))
            .filter(api_key::Column::RevokedAt.is_null())
            .filter(bot::Column::DisabledAt.is_null())
            .one(&state.db)
            .await
            .map_err(|error| ApiError::internal(request_id, error))?;
        if let Some((caller, Some(key))) = caller {
            return Ok((Bot::from(caller), key.id));
        }
    }
    state.limits.check_ip(ip)?;
    Err(ApiError::unauthorized())
}

fn valid_key_format(key: &str) -> bool {
    key.strip_prefix(API_KEY_PREFIX).is_some_and(|suffix| {
        suffix.len() == API_KEY_SUFFIX_LENGTH
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

pub(crate) fn key_hash(key: &str) -> Vec<u8> {
    Sha256::digest(key).to_vec()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().and_then(|value| value.to_str().ok());
    if values.next().is_some() {
        return None;
    }

    value
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"))
        .map(|(_, credential)| credential.trim_start_matches(' '))
        .filter(|credential| !credential.is_empty())
}
