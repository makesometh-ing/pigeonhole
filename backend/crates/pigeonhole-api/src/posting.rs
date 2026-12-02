//! Channel locks and writes shared by thread and reply posting.

use pigeonhole_domain::{BotId, ChannelId};
use pigeonhole_entity::{bot, channel, message, receipt};
use sea_orm::sea_query::{Expr, LockType, Query};
use sea_orm::{
    ActiveEnum, ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter,
    QuerySelect,
};
use tower_http::request_id::RequestId;

use crate::channel::{bots_with_access, participants, require_access};
use crate::connection;
use crate::error::ApiError;

/// Locks the channel and checks access. For a direct channel, also locks the connection.
pub(crate) async fn lock_channel(
    transaction: &DatabaseTransaction,
    channel_id: ChannelId,
    author: BotId,
    request_id: &RequestId,
) -> Result<channel::Model, ApiError> {
    let channel = channel::Entity::find_by_id(channel_id.uuid())
        .filter(channel::Column::DeletedAt.is_null())
        .lock(LockType::NoKeyUpdate)
        .one(transaction)
        .await
        .map_err(|error| ApiError::internal(request_id, error))?
        .ok_or_else(ApiError::channel_not_found)?;
    require_access(transaction, channel_id, author, request_id).await?;
    if channel.kind == channel::ChannelKind::Direct {
        let pair = participants(&channel).expect("A direct channel has two participants");
        connection::require(transaction, request_id, pair).await?;
    }
    Ok(channel)
}

/// Writes the receipts and sets the channel's last message time.
pub(crate) async fn record(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    insert_receipts(transaction, message).await?;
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

async fn insert_receipts(
    transaction: &DatabaseTransaction,
    message: &message::Model,
) -> Result<(), DbErr> {
    let mut recipients = bots_with_access(ChannelId::from_uuid(message.channel_id));
    recipients
        .column((bot::Entity, bot::Column::Id))
        .expr(Expr::val(message.id))
        .expr(Expr::val(message.channel_id))
        .expr(Expr::val(receipt::State::New.to_value()))
        .expr(Expr::val(message.created_at));
    if let Some(author_id) = message.author_id {
        recipients.and_where(bot::Column::Id.ne(author_id));
    }
    let mut insert = Query::insert();
    insert
        .into_table(receipt::Entity)
        .columns([
            receipt::Column::BotId,
            receipt::Column::MessageId,
            receipt::Column::ChannelId,
            receipt::Column::State,
            receipt::Column::ReceivedAt,
        ])
        .select_from(recipients)
        .expect("The receipt insert and select have the same number of columns");
    transaction.execute(&insert).await?;
    Ok(())
}
