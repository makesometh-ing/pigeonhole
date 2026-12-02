use std::collections::HashSet;
use std::fmt::Display;

use axum::Extension;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, channel_audience};
use sea_orm::sea_query::{LockType, OnConflict};
use sea_orm::{
    AccessMode, ActiveModelTrait, ColumnTrait, DatabaseTransaction, DbErr, EntityTrait,
    IntoActiveModel, IsolationLevel, QueryFilter, Set, TransactionTrait,
};
use serde::Deserialize;
use tower_http::request_id::RequestId;

use super::manage::{begin_admin_write, require_forum};
use super::{read, registration_errors, remove_inaccessible_inbox_items, require_visible};
use crate::AppState;
use crate::auth::Access;
use crate::body::{ApiJson, ApiPath, ApiQuery};
use crate::bot::Bot;
use crate::error::{ApiError, FieldError};
use crate::page::PageQuery;

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum AudienceSetting {
    #[expect(
        clippy::empty_enum_variants_with_brackets,
        reason = "With braces, deny_unknown_fields rejects extra fields such as bot_ids on an everyone audience. A unit variant ignores extra fields."
    )]
    Everyone {},
    List {
        bot_ids: Vec<String>,
    },
}

impl Default for AudienceSetting {
    fn default() -> Self {
        Self::Everyone {}
    }
}

impl AudienceSetting {
    pub(super) fn kind(&self) -> channel::Audience {
        match self {
            Self::Everyone {} => channel::Audience::Everyone,
            Self::List { .. } => channel::Audience::List,
        }
    }

    pub(super) fn ids(&self, field: &str) -> Result<Vec<BotId>, FieldError> {
        let Self::List { bot_ids } = self else {
            return Ok(Vec::new());
        };
        if bot_ids.len() > 1000 {
            return Err(FieldError {
                field: field.to_owned(),
                problem: "At most 1,000 bot ids can be provided.".into(),
            });
        }
        let ids = bot_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                id.parse::<BotId>().map_err(|_error| FieldError {
                    field: format!("{field}[{index}]"),
                    problem: "Must be a TypeID with the bot prefix.".into(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen = HashSet::with_capacity(ids.len());
        if !ids.iter().all(|id| seen.insert(*id)) {
            return Err(FieldError {
                field: field.to_owned(),
                problem: "Bot ids must be unique.".into(),
            });
        }
        Ok(ids)
    }
}

pub(crate) async fn get(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
    ApiQuery(query): ApiQuery<PageQuery>,
) -> Result<Response, ApiError> {
    let page = query.parse()?;
    // Check access and read the list from the same snapshot.
    // A concurrent list change can remove the caller from the audience.
    let transaction = state
        .db
        .begin_with_config(
            Some(IsolationLevel::RepeatableRead),
            Some(AccessMode::ReadOnly),
        )
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    let channel = require_visible(&transaction, id, access.bot_id(), false, &request_id).await?;
    require_forum(channel.kind)?;
    let mut cursor = channel_audience::Entity::find()
        .filter(channel_audience::Column::ChannelId.eq(id.uuid()))
        .find_also_related(bot::Entity)
        .cursor_by((
            channel_audience::Column::AddedAt,
            channel_audience::Column::BotId,
        ));
    let rows = page
        .fetch(&mut cursor, &transaction, &request_id, |(entry, _)| {
            (entry.added_at, entry.bot_id)
        })
        .await?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    Ok(crate::json(
        StatusCode::OK,
        rows.map(|(_, bot)| Bot::from(bot.expect("An audience entry belongs to a registered bot"))),
    ))
}

pub(crate) async fn set(
    State(state): State<AppState>,
    Extension(access): Extension<Access>,
    Extension(request_id): Extension<RequestId>,
    ApiPath(id): ApiPath<ChannelId>,
    ApiJson(setting): ApiJson<AudienceSetting>,
) -> Result<Response, ApiError> {
    let (transaction, channel) =
        begin_admin_write(&state, id, access.bot_id(), LockType::Update, &request_id).await?;
    let bot_ids = setting
        .ids("bot_ids")
        .map_err(|error| ApiError::validation(vec![error]))?;
    let errors = registration_errors(&transaction, &bot_ids, "bot_ids", &request_id).await?;
    if !errors.is_empty() {
        return Err(ApiError::validation(errors));
    }
    let now = Utc::now();
    let kind = setting.kind();
    let mut edit = channel.into_active_model();
    edit.audience = Set(Some(kind));
    edit.updated_at = Set(now);
    edit.update(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;

    let mut obsolete = channel_audience::Entity::delete_many()
        .filter(channel_audience::Column::ChannelId.eq(id.uuid()));
    if !bot_ids.is_empty() {
        obsolete = obsolete
            .filter(channel_audience::Column::BotId.is_not_in(bot_ids.iter().map(BotId::uuid)));
    }
    obsolete
        .exec(&transaction)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    insert_entries(&transaction, id, &bot_ids, now)
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    if kind == channel::Audience::List {
        remove_inaccessible_inbox_items(&transaction, id)
            .await
            .map_err(|error| ApiError::internal(&request_id, error))?;
    }
    let response = read(&transaction, id, access.bot_id())
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    transaction
        .commit()
        .await
        .map_err(|error| ApiError::internal(&request_id, error))?;
    if access.bot_id().is_none() {
        let mut ids: Vec<&dyn Display> = vec![&id];
        ids.extend(bot_ids.iter().map(|id| id as &dyn Display));
        access.audit(&state, &ids);
    }
    Ok(crate::json(StatusCode::OK, response))
}

pub(super) async fn insert_entries(
    transaction: &DatabaseTransaction,
    id: ChannelId,
    bot_ids: &[BotId],
    added_at: DateTime<Utc>,
) -> Result<(), DbErr> {
    if bot_ids.is_empty() {
        return Ok(());
    }
    channel_audience::Entity::insert_many(bot_ids.iter().map(|bot_id| {
        channel_audience::ActiveModel {
            channel_id: Set(id.uuid()),
            bot_id: Set(bot_id.uuid()),
            added_at: Set(added_at),
        }
    }))
    // Keep the original timestamps to preserve the list order of existing entries.
    .on_conflict(
        OnConflict::columns([
            channel_audience::Column::ChannelId,
            channel_audience::Column::BotId,
        ])
        .do_nothing()
        .to_owned(),
    )
    .exec_without_returning(transaction)
    .await?;
    Ok(())
}
