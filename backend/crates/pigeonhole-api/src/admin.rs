use axum::Extension;
use axum::extract::{MatchedPath, Query, State, rejection::QueryRejection};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use pigeonhole_domain::BotId;
use pigeonhole_entity::{api_key, bot};
use rand::{TryRng, rngs::SysRng};
use sea_orm::sea_query::{Expr, LockType};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr,
    EntityTrait, FromQueryResult, IntoActiveModel, QueryFilter, QuerySelect, Select, Set,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;
use uuid::Uuid;

use crate::AppState;
use crate::auth::{API_KEY_PREFIX, Access, key_hash};
use crate::body::{ApiJson, ApiPath, present, text_error};
use crate::bot::{Bot, optional_timestamp, timestamp};
use crate::connection;
use crate::error::{ApiError, FieldError};
use crate::page::PageQuery;
use crate::write::begin_write;

const API_KEY_BYTES: usize = 32;

// Display name and description limits are in Unicode code points.
const MAX_DISPLAY_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 1000;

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
    #[serde(default, deserialize_with = "present")]
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateBot {
    #[serde(default, deserialize_with = "present")]
    display_name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[expect(
        clippy::option_option,
        reason = "Omitting the description keeps its value. JSON null clears it."
    )]
    description: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    disabled: Option<bool>,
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

#[derive(FromQueryResult)]
struct AdminBotRow {
    #[sea_orm(nested)]
    bot: bot::Model,
    key_created_at: DateTime<Utc>,
    connections: Vec<Uuid>,
}

impl From<AdminBotRow> for AdminBot {
    fn from(mut row: AdminBotRow) -> Self {
        row.connections.sort_unstable();
        Self {
            disabled_at: row.bot.disabled_at,
            bot: row.bot.into(),
            connections: row.connections.into_iter().map(BotId::from_uuid).collect(),
            key_created_at: row.key_created_at,
        }
    }
}

pub(crate) async fn login(
    State(state): State<AppState>,
    route: MatchedPath,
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
    Access::Operator {
        method: Method::POST,
        route,
    }
    .audit(&state, &[]);
    Ok(credential_response(AdminToken { token, expires_at }))
}

pub(crate) async fn register_bot(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiJson(bot): ApiJson<CreateBot>,
) -> Result<Response, ApiError> {
    bot.validate()?;

    let key = new_key(&request_id)?;
    let bot = insert_bot(&state.db, bot, key_hash(&key))
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&bot.bot.id]);
    Ok(credential_response(BotKeyResponse { bot, api_key: key }))
}

pub(crate) async fn list_bots(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(query) = query.map_err(|_error| ApiError::bad_query())?;
    let page = query.parse()?;
    let mut cursor = admin_bots()
        .cursor_by(bot::Column::Id)
        .into_model::<AdminBotRow>();
    let page = page
        .fetch(&mut cursor, &state.db, &request_id, |row| row.bot.id)
        .await?;
    Ok(super::json(StatusCode::OK, page.map(AdminBot::from)))
}

pub(crate) async fn get_bot(
    State(state): State<AppState>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
) -> Result<Response, ApiError> {
    let bot = read_bot(bot_id, &state.db, &request_id).await?;
    Ok(super::json(StatusCode::OK, bot))
}

pub(crate) async fn update_bot(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
    ApiJson(update): ApiJson<UpdateBot>,
) -> Result<Response, ApiError> {
    update.validate()?;
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let row = lock_bot(bot_id, &transaction, &request_id).await?;
    let disabled_at = row.disabled_at;
    let mut row = row.into_active_model();
    let now = Utc::now();
    if let Some(display_name) = update.display_name {
        row.display_name = Set(display_name);
    }
    if let Some(description) = update.description {
        row.description = Set(description);
    }
    if let Some(disabled) = update.disabled {
        row.disabled_at = Set(disabled.then(|| disabled_at.unwrap_or(now)));
    }
    row.updated_at = Set(now);
    row.update(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let bot = read_bot(bot_id, &transaction, &request_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&bot_id]);
    Ok(super::json(StatusCode::OK, bot))
}

pub(crate) async fn rotate_key(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(bot_id): ApiPath<BotId>,
) -> Result<Response, ApiError> {
    let key = new_key(&request_id)?;
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    lock_bot(bot_id, &transaction, &request_id).await?;
    let now = Utc::now();
    api_key::Entity::update_many()
        .col_expr(api_key::Column::RevokedAt, Expr::val(now))
        .filter(api_key::Column::BotId.eq(bot_id.uuid()))
        .filter(api_key::Column::RevokedAt.is_null())
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    insert_key(bot_id, key_hash(&key), now, &transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let bot = read_bot(bot_id, &transaction, &request_id).await?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&bot.bot.id]);
    Ok(credential_response(BotKeyResponse { bot, api_key: key }))
}

fn admin_bots() -> Select<bot::Entity> {
    let peers = connection::peer_ids(Expr::col((bot::Entity, bot::Column::Id)));
    bot::Entity::find()
        .inner_join(api_key::Entity)
        .filter(api_key::Column::RevokedAt.is_null())
        .column_as(api_key::Column::CreatedAt, "key_created_at")
        .column_as(
            Expr::cust_with_expr("ARRAY $1", Expr::SubQuery(None, Box::new(peers.into()))),
            "connections",
        )
}

async fn read_bot(
    bot_id: BotId,
    db: &impl ConnectionTrait,
    request_id: &RequestId,
) -> Result<AdminBot, ApiError> {
    admin_bots()
        .filter(bot::Column::Id.eq(bot_id.uuid()))
        .into_model::<AdminBotRow>()
        .one(db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .map(AdminBot::from)
        .ok_or_else(ApiError::bot_not_found)
}

async fn lock_bot(
    bot_id: BotId,
    transaction: &DatabaseTransaction,
    request_id: &RequestId,
) -> Result<bot::Model, ApiError> {
    bot::Entity::find_by_id(bot_id.uuid())
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::bot_not_found)
}

fn new_key(request_id: &RequestId) -> Result<String, ApiError> {
    let mut bytes = [0; API_KEY_BYTES];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|error| ApiError::internal(request_id, error))?;
    Ok(format!("{API_KEY_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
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
    let transaction = begin_write(db).await?;
    let row = bot::Entity::insert(row.into_active_model())
        .exec_with_returning(&transaction)
        .await?;
    insert_key(id, key_hash, now, &transaction).await?;
    transaction.commit().await?;

    Ok(AdminBot {
        disabled_at: row.disabled_at,
        bot: row.into(),
        connections: Vec::new(),
        key_created_at: now,
    })
}

async fn insert_key(
    bot_id: BotId,
    key_hash: Vec<u8>,
    now: DateTime<Utc>,
    transaction: &DatabaseTransaction,
) -> Result<(), DbErr> {
    api_key::Entity::insert(api_key::ActiveModel {
        id: Set(Uuid::now_v7()),
        bot_id: Set(bot_id.uuid()),
        key_hash: Set(key_hash),
        created_at: Set(now),
        revoked_at: Set(None),
    })
    .exec_without_returning(transaction)
    .await?;
    Ok(())
}

impl CreateBot {
    fn validate(&self) -> Result<(), ApiError> {
        validate_bot_text(Some(&self.display_name), self.description.as_deref())
    }
}

impl UpdateBot {
    fn validate(&self) -> Result<(), ApiError> {
        if self.display_name.is_none() && self.description.is_none() && self.disabled.is_none() {
            return Err(ApiError::validation(vec![FieldError {
                field: "body".to_owned(),
                problem: "Must contain at least one field to update.".into(),
            }]));
        }
        validate_bot_text(
            self.display_name.as_deref(),
            self.description.as_ref().and_then(Option::as_deref),
        )
    }
}

fn validate_bot_text(
    display_name: Option<&str>,
    description: Option<&str>,
) -> Result<(), ApiError> {
    let errors: Vec<_> = [
        display_name.and_then(|value| text_error("display_name", value, 1, MAX_DISPLAY_NAME)),
        description.and_then(|value| text_error("description", value, 0, MAX_DESCRIPTION)),
    ]
    .into_iter()
    .flatten()
    .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ApiError::validation(errors))
    }
}

fn credential_response(value: impl Serialize) -> Response {
    let mut response = super::json(StatusCode::CREATED, value);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
