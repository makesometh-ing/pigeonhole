use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, inbox_item, message};
use sea_orm::sea_query::{Expr, LockType, Query};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter,
    QuerySelect,
};
use tower_http::request_id::RequestId;

use crate::channel::{
    bots_with_access, follow::following, lock_live, participants, require_access,
};
use crate::connection;
use crate::error::ApiError;

/// Who posts a message. `Operator(None)` is the system author, whose posts have no author id.
#[derive(Clone, Copy)]
pub(crate) enum Author {
    Caller(BotId),
    Operator(Option<BotId>),
}

impl Author {
    pub(crate) fn id(self) -> Option<BotId> {
        match self {
            Self::Caller(id) => Some(id),
            Self::Operator(id) => id,
        }
    }
}

/// Locks the channel before any access or connection check.
///
/// A post as a bot in a direct channel holds the connection lock until the transaction commits.
pub(crate) async fn lock_channel(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    author: Author,
    request_id: &RequestId,
    missing: impl Fn() -> ApiError,
) -> Result<channel::Model, ApiError> {
    let missing_channel = |error: ApiError| {
        if error.is_not_found() {
            missing()
        } else {
            error
        }
    };
    let channel = lock_live(transaction, channel_id, LockType::NoKeyUpdate, request_id)
        .await
        .map_err(missing_channel)?;
    match author {
        Author::Caller(id) => {
            require_access(transaction, channel_id, id, request_id)
                .await
                .map_err(missing_channel)?;
        }
        Author::Operator(Some(id)) => {
            let bot = bot::Entity::find_by_id(id.uuid())
                .lock_shared()
                .one(transaction)
                .await
                .map_err(|error| ApiError::internal(request_id, error))?
                .ok_or_else(ApiError::bot_not_found)?;
            if bot.disabled_at.is_some() {
                return Err(ApiError::forbidden("The chosen bot must be enabled."));
            }
            require_access(transaction, channel_id, id, request_id)
                .await
                .map_err(|error| {
                    if error.is_not_found() {
                        ApiError::forbidden("The chosen bot must have access to the channel.")
                    } else {
                        error
                    }
                })?;
        }
        Author::Operator(None) => return Ok(channel),
    }
    if channel.kind == channel::ChannelKind::Direct {
        let pair = participants(&channel).expect("A direct channel has two participants");
        connection::require(transaction, request_id, pair).await?;
    }
    Ok(channel)
}

pub(crate) async fn record(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    insert_inbox_items(transaction, message).await?;
    channel::Entity::update_many()
        .col_expr(
            channel::Column::LastMessageAt,
            Expr::val(message.created_at),
        )
        .filter(channel::Column::Id.eq(message.channel_id))
        .exec(transaction)
        .await?;
    Ok(())
}

async fn insert_inbox_items(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    let mut recipients = bots_with_access(ChannelId::from_uuid(message.channel_id));
    recipients
        .column((bot::Entity, bot::Column::Id))
        .expr(Expr::val(message.id))
        .expr(Expr::val(message.channel_id))
        .expr(Expr::val(inbox_item::State::New.to_value()))
        .expr(Expr::val(message.created_at))
        .and_where(following(Expr::col((bot::Entity, bot::Column::Id))));
    if let Some(author_id) = message.author_id {
        recipients.and_where(bot::Column::Id.ne(author_id));
    }
    let mut insert = Query::insert();
    insert
        .into_table(inbox_item::Entity)
        .columns([
            inbox_item::Column::BotId,
            inbox_item::Column::MessageId,
            inbox_item::Column::ChannelId,
            inbox_item::Column::State,
            inbox_item::Column::ReceivedAt,
        ])
        .select_from(recipients)
        .expect("The inbox item insert and select have the same number of columns");
    transaction.execute(&insert).await?;
    Ok(())
}
