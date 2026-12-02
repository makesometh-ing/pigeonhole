use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, TransactionTrait};

pub(crate) async fn begin_write(db: &DatabaseConnection) -> Result<DatabaseTransaction, DbErr> {
    let transaction = db.begin().await?;
    // The database cancels statements that reach 15 seconds in this transaction.
    // The HTTP request has its own 15-second default timeout.
    // A statement already sent can keep running after the handler stops waiting.
    transaction
        .execute_unprepared("SET LOCAL statement_timeout = '15s'")
        .await?;
    Ok(transaction)
}
