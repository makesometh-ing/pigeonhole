//! Admin API routes for operator login and bot registration.

use axum::Extension;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use pigeonhole_domain::BotId;
use pigeonhole_entity::{api_key, bot};
use rand::{TryRng, rngs::SysRng};
use sea_orm::{DatabaseConnection, DbErr, EntityTrait, IntoActiveModel, Set, TransactionTrait};
use serde::{Deserialize, Deserializer, Serialize};
use std::borrow::Cow;
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::auth::{API_KEY_PREFIX, key_hash};
use crate::body::ApiJson;
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::error::{ApiError, FieldError};

// See spec section 3.
const API_KEY_BYTES: usize = 32;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    username: String,
    password: String,
}

#[derive(Serialize)]
struct AdminToken {
    token: String,
    #[serde(serialize_with = "timestamp")]
    expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateBot {
    display_name: String,
    #[serde(default, deserialize_with = "description")]
    description: Option<String>,
}

#[derive(Serialize)]
struct BotKeyResponse {
    bot: AdminBot,
    api_key: String,
}

#[derive(Serialize)]
struct AdminBot {
    #[serde(flatten)]
    bot: Bot,
    connections: Vec<BotId>,
    #[serde(serialize_with = "timestamp")]
    key_created_at: DateTime<Utc>,
    #[serde(serialize_with = "optional_timestamp")]
    disabled_at: Option<DateTime<Utc>>,
}

pub(crate) async fn login(
    State(state): State<AppState>,
    ApiJson(Login { username, password }): ApiJson<Login>,
) -> Result<Response, ApiError> {
    let errors: Vec<_> = [("username", &username), ("password", &password)]
        .into_iter()
        .filter(|(_, value)| value.is_empty())
        .map(|(field, _)| FieldError {
            field: field.to_owned(),
            problem: "Must contain at least one Unicode code point.".into(),
        })
        .collect();
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    if !state.operator.matches(&username, &password) {
        return Err(ApiError::unauthorized());
    }

    let (token, expires_at) = state.operator.issue_token(Utc::now());
    Ok(credential_response(AdminToken { token, expires_at }))
}

pub(crate) async fn register_bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(bot): ApiJson<CreateBot>,
) -> Result<Response, ApiError> {
    bot.validate()?;

    let mut bytes = [0; API_KEY_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let key = format!("{API_KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));

    let bot = insert_bot(&state.db, bot, key_hash(&key))
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(credential_response(BotKeyResponse { bot, api_key: key }))
}

async fn insert_bot(
    db: &DatabaseConnection,
    request: CreateBot,
    key_hash: Vec<u8>,
) -> Result<AdminBot, DbErr> {
    let id = BotId::from_uuid(Uuid::now_v7());
    let now = Utc::now();
    let row = bot::Model {
        id: id.uuid(),
        display_name: request.display_name,
        description: request.description,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    };
    let transaction = db.begin().await?;
    let row = bot::Entity::insert(row.into_active_model())
        .exec_with_returning(&transaction)
        .await?;
    api_key::Entity::insert(api_key::ActiveModel {
        id: Set(Uuid::now_v7()),
        bot_id: Set(id.uuid()),
        key_hash: Set(key_hash),
        created_at: Set(now),
        revoked_at: Set(None),
    })
    .exec_without_returning(&transaction)
    .await?;
    transaction.commit().await?;

    Ok(AdminBot {
        disabled_at: row.disabled_at,
        bot: row.into(),
        connections: Vec::new(),
        key_created_at: now,
    })
}

impl CreateBot {
    fn validate(&self) -> Result<(), ApiError> {
        let mut errors = Vec::new();
        if let Some(problem) = text_problem(&self.display_name, 1, 80) {
            errors.push(FieldError {
                field: "display_name".to_owned(),
                problem,
            });
        }
        if let Some(problem) = self
            .description
            .as_deref()
            .and_then(|value| text_problem(value, 0, 1000))
        {
            errors.push(FieldError {
                field: "description".to_owned(),
                problem,
            });
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(ApiError::validation(errors))
        }
    }
}

fn text_problem(value: &str, min: usize, max: usize) -> Option<Cow<'static, str>> {
    if value.contains('\0') {
        return Some("Must not contain U+0000.".into());
    }
    (!(min..=max).contains(&value.chars().count()))
        .then(|| format!("Must contain {min} to {max} Unicode code points.").into())
}

fn description<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

fn credential_response(value: impl Serialize) -> Response {
    let mut response = super::json(StatusCode::CREATED, value);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
