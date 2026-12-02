use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, channel_admin, inbox_item, message};
use sea_orm::sea_query::{Expr, LockType};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, DatabaseTransaction, EntityTrait, IntoActiveModel, QueryFilter,
    Set,
};
use serde::{Deserialize, Serialize};
use tower_http::request_id::RequestId;

use super::{
    lock_live, lock_with_access, read, remove_inaccessible_inbox_items_for_bot, require_visible,
};
use crate::AppState;
use crate::auth::Access;
use crate::body::{ApiJson, ApiPath, ApiQuery, present, text_error};
use crate::bot::{Bot, require_registered, timestamp};
use crate::error::ApiError;
use crate::page::PageQuery;
use crate::write::begin_write;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateChannel {
    #[serde(default, deserialize_with = "present")]
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[expect(
        clippy::option_option,
        reason = "Omitting the description keeps its value. JSON null clears it."
    )]
    description: Option<Option<String>>,
}

#[derive(Serialize)]
struct ChannelAdmin {
    channel_id: ChannelId,
    bot: Bot,
    #[serde(serialize_with = "timestamp")]
    added_at: DateTime<Utc>,
}

impl From<(channel_admin::Model, bot::Model)> for ChannelAdmin {
    fn from((role, bot): (channel_admin::Model, bot::Model)) -> Self {
        Self {
            channel_id: ChannelId::from_uuid(role.channel_id),
            bot: bot.into(),
            added_at: role.added_at,
        }
    }
}

pub(crate) async fn edit(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
    ApiJson(request): ApiJson<UpdateChannel>,
) -> Result<Response, ApiError> {
    request.validate()?;
    let (transaction, channel) = begin_admin_write(
        &state,
        id,
        access.bot_id(),
        LockType::NoKeyUpdate,
        &request_id,
    )
    .await?;
    let mut edit = channel.into_active_model();
    if let Some(title) = request.title {
        edit.title = Set(Some(title));
    }
    if let Some(description) = request.description {
        edit.description = Set(description);
    }
    edit.updated_at = Set(Utc::now());
    edit.update(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let response = read(&transaction, id, access.bot_id())
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&id]);
    Ok(crate::json(StatusCode::OK, response))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
) -> Result<StatusCode, ApiError> {
    let (transaction, channel) = if let Some(caller) = access.bot_id() {
        begin_admin_write(&state, id, Some(caller), LockType::Update, &request_id).await?
    } else {
        let transaction = begin_write(&state.db)
            .await
            .map_err(|error| ApiError::internal(&request_id, error))?;
        let channel = lock_live(&transaction, id, LockType::Update, &request_id).await?;
        (transaction, channel)
    };
    let now = Utc::now();
    let mut edit = channel.into_active_model();
    edit.deleted_at = Set(Some(now));
    edit.update(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    message::Entity::update_many()
        .col_expr(message::Column::DeletedAt, Expr::val(now))
        .col_expr(message::Column::ReplyCount, Expr::val(0))
        .filter(message::Column::ChannelId.eq(id.uuid()))
        .filter(message::Column::DeletedAt.is_null())
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    inbox_item::Entity::delete_many()
        .filter(inbox_item::Column::ChannelId.eq(id.uuid()))
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&id]);
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn list_admins(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> Result<Response, ApiError> {
    let page = query.parse()?;
    let channel = require_visible(&state.db, id, access.bot_id(), false, &request_id).await?;
    require_forum(channel.kind)?;
    let mut cursor = channel_admin::Entity::find()
        .filter(channel_admin::Column::ChannelId.eq(id.uuid()))
        .find_also_related(bot::Entity)
        .cursor_by((channel_admin::Column::AddedAt, channel_admin::Column::BotId));
    let rows = page
        .fetch(&mut cursor, &state.db, &request_id, |(role, _)| {
            (role.added_at, role.bot_id)
        })
        .await?;
    Ok(crate::json(
        StatusCode::OK,
        rows.map(|(role, bot)| {
            ChannelAdmin::from((
                role,
                bot.expect("A channel admin belongs to a registered bot"),
            ))
        }),
    ))
}

pub(crate) async fn add_admin(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath((id, bot_id)): ApiPath<(ChannelId, BotId)>,
) -> Result<Response, ApiError> {
    let (transaction, _) =
        begin_admin_write(&state, id, access.bot_id(), LockType::Update, &request_id).await?;
    let bot = require_registered(&transaction, bot_id, &request_id).await?;
    let existing = channel_admin::Entity::find_by_id((id.uuid(), bot_id.uuid()))
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let (status, role) = if let Some(role) = existing {
        (StatusCode::OK, role)
    } else {
        let role = channel_admin::ActiveModel {
            channel_id: Set(id.uuid()),
            bot_id: Set(bot_id.uuid()),
            added_at: Set(Utc::now()),
        }
        .insert(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
        (StatusCode::CREATED, role)
    };
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&id, &bot_id]);
    Ok(crate::json(status, ChannelAdmin::from((role, bot))))
}

pub(crate) async fn remove_admin(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath((id, bot_id)): ApiPath<(ChannelId, BotId)>,
) -> Result<StatusCode, ApiError> {
    let (transaction, _) =
        begin_admin_write(&state, id, access.bot_id(), LockType::Update, &request_id).await?;
    let another_admin = channel_admin::Entity::find()
        .filter(channel_admin::Column::ChannelId.eq(id.uuid()))
        .filter(channel_admin::Column::BotId.ne(bot_id.uuid()))
        .one(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    if another_admin.is_none() {
        return Err(ApiError::last_admin(id));
    }
    let removed = channel_admin::Entity::delete_by_id((id.uuid(), bot_id.uuid()))
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    if removed.rows_affected == 0 {
        return Err(ApiError::channel_admin_not_found());
    }
    remove_inaccessible_inbox_items_for_bot(&transaction, id, bot_id)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    access.audit(&state, &[&id, &bot_id]);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn begin_admin_write(
    state: &AppState,
    id: ChannelId,
    caller: Option<BotId>,
    lock: LockType,
    request_id: &RequestId,
) -> Result<(DatabaseTransaction, channel::Model), ApiError> {
    let transaction = begin_write(&state.db)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?;
    let channel = if let Some(caller) = caller {
        lock_with_access(&transaction, id, caller, lock, request_id).await?
    } else {
        lock_live(&transaction, id, lock, request_id).await?
    };
    require_forum(channel.kind)?;
    if let Some(caller) = caller {
        channel_admin::Entity::find_by_id((id.uuid(), caller.uuid()))
            .one(&transaction)
            .await
            .map_err(|error| ApiError::internal(request_id, error))?
            .ok_or_else(ApiError::channel_admin_required)?;
    }
    Ok((transaction, channel))
}

pub(super) fn require_forum(kind: channel::ChannelKind) -> Result<(), ApiError> {
    match kind {
        channel::ChannelKind::Forum => Ok(()),
        channel::ChannelKind::Direct => Err(ApiError::direct_channel()),
    }
}

impl UpdateChannel {
    fn validate(&self) -> Result<(), ApiError> {
        if self.title.is_none() && self.description.is_none() {
            return Err(ApiError::invalid_field(
                "body",
                "At least one of title and description is required.",
            ));
        }
        let errors: Vec<_> = [
            self.title
                .as_deref()
                .and_then(|value| text_error("title", value, 1, 200)),
            self.description
                .as_ref()
                .and_then(Option::as_deref)
                .and_then(|value| text_error("description", value, 0, 4000)),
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
}
